//! Tests für den Aktions-Lebenszyklus (Vorschlag, Filter-Auswertung,
//! Risiko/Injection-Eskalation, Ausführung) — Spec 0083: reine Verschiebung
//! aus `orchestration::tests`, keine Verhaltensänderung.

use std::sync::Arc;

use async_trait::async_trait;
use ssh_manager_core::ai::{AiError, AiEvent, AiProvider, RedactedContext};
use ssh_manager_core::filter::{EffectiveScope, FilterEngine, PolicyRules, PolicyStore, Rule};

use crate::events::TestEmitter;
use crate::orchestration::run_chat_turn;
use crate::session::SessionManager;

use super::super::remote_files::under_posix_sh;
use super::super::test_support::*;
use super::*;
use ssh_manager_core::ssh::CommandShell;

#[tokio::test]
async fn test_autoexec_path_runs_command_and_records_result() {
    let session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "ls -la".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("ls -la", output("total 0")),
    );
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let event_names = event_names_excluding_auto_continuation(&events);
    assert_eq!(
        event_names,
        vec!["chat-action-proposed", "chat-action-result"]
    );
    let (_, proposed_payload) = &events[0];
    assert_eq!(proposed_payload["decision"], serde_json::json!("AutoExec"));

    let history = session.ai.context.lock().await.history.clone();
    assert_eq!(history.len(), 1);
    assert!(matches!(
        history[0].content,
        MessageContent::CommandResult { .. }
    ));
}

/// Spec 0102 (Non-goal, ADR 0059): ein KI-Kommando läuft unabhängig vom
/// Startverzeichnis des Servers im Home — das ausgeführte Kommando ist
/// wörtlich der Vorschlag, ohne vorangestelltes `cd`. Geprüft mit und ohne
/// Startverzeichnis, jeweils nachdem Terminal und Dateibrowser es bereits
/// aufgelöst haben.
#[tokio::test]
async fn test_ai_command_is_unchanged_by_start_directory() {
    for configured in [None, Some("/srv/app"), Some("~/projects")] {
        let transport = MockSshTransport::default().with_response("ls -la", output("total 0"));
        let executed = transport.executed_handle();
        let mut session = test_session(
            vec![
                AiEvent::ActionProposed(AiAction::SuggestCommand {
                    command: "ls -la".to_string(),
                }),
                AiEvent::Done,
            ],
            transport,
        )
        .with_start_directory(configured.map(str::to_string));
        session
            .set_sftp_for_tests(Box::new(crate::start_directory::test_stubs::stub(
                &["/srv/app", "./projects"],
                &[],
            )))
            .await;
        session
            .set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));
        let browser = crate::start_directory::file_browser_start(&session).await;
        if configured.is_some() {
            assert_ne!(browser.path, ".", "Startverzeichnis sollte gefunden sein");
        }

        run_chat_turn(
            &session,
            Uuid::new_v4(),
            &TestEmitter::default(),
            empty_store(),
            &ConfirmationRegistry::new(),
        )
        .await;

        assert_eq!(
            *executed.lock().unwrap(),
            vec!["ls -la".to_string()],
            "start directory {configured:?}"
        );
    }
}

/// Spec 0065, Teil 2 (Regressionstest): eine Antwort, die mit
/// `AiEvent::TextTruncated` statt `AiEvent::Done` endet, muss (a) den
/// bis dahin gestreamten Text trotzdem in die Historie/den Ledger
/// übernehmen (genau wie bei `Done` — "bleibt sichtbar, ist gültig, nur
/// unvollständig") und (b) ein `chat-response-truncated`-Event für die
/// richtige Session auslösen, DAMIT das Frontend den Hinweis + „Weiter"
/// anzeigen kann — kein Text-Hinweis im Inhalt selbst (Lehre aus Spec
/// 0057, s. `emit_chat_response_truncated`-Doc-Kommentar).
#[tokio::test]
async fn test_text_truncated_event_keeps_partial_text_and_emits_notice() {
    let session = test_session(
        vec![
            AiEvent::TextDelta("Teil".to_string()),
            AiEvent::TextDelta("antwort".to_string()),
            AiEvent::TextTruncated,
        ],
        MockSshTransport::default(),
    );
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();

    run_chat_turn(
        &session,
        session_id,
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let event_names = event_names_excluding_auto_continuation(&events);
    assert!(
        event_names.contains(&"chat-response-truncated"),
        "erwartet ein chat-response-truncated-Event, bekam: {event_names:?}"
    );
    let (_, payload) = events
        .iter()
        .find(|(name, _)| name == "chat-response-truncated")
        .expect("chat-response-truncated fehlt");
    assert_eq!(payload["sessionId"], serde_json::json!(session_id));

    let history = session.ai.context.lock().await.history.clone();
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].content,
        MessageContent::Text("Teilantwort".to_string())
    );
    assert!(matches!(history[0].role, Role::Assistant));
}

/// T11 (Spec 0080, A2): eine Runde, die nur mit `Done` endet (Runde 1
/// eines Turns — beantwortet direkt die Nutzer-Nachricht) → genau ein
/// `chat-response-empty`, keine Ledger-/Historie-Zeile (`flush_text_
/// buffer` schreibt bei leerem Puffer nichts, s. dortige Prüfung).
#[tokio::test]
async fn test_bare_done_round_emits_chat_response_empty_once_with_no_history_entry() {
    let session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();

    run_chat_turn(
        &session,
        session_id,
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let event_names = event_names_excluding_auto_continuation(&events);
    assert_eq!(event_names, vec!["chat-response-empty"]);
    let (_, payload) = events
        .iter()
        .find(|(name, _)| name == "chat-response-empty")
        .expect("chat-response-empty fehlt");
    assert_eq!(payload["sessionId"], serde_json::json!(session_id));

    let history = session.ai.context.lock().await.history.clone();
    assert!(
        history.is_empty(),
        "eine leere Runde darf keine Historien-/Ledger-Zeile hinterlassen: {history:?}"
    );
}

/// T12 (Spec 0080, Wächter): Text + `Done` → kein `chat-response-empty`.
#[tokio::test]
async fn test_text_then_done_does_not_emit_chat_response_empty() {
    let session = test_session(
        vec![AiEvent::TextDelta("Hallo.".to_string()), AiEvent::Done],
        MockSshTransport::default(),
    );
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let event_names = event_names_excluding_auto_continuation(&events);
    assert!(
        !event_names.contains(&"chat-response-empty"),
        "eine Antwort mit Text darf nicht als leer gelten: {event_names:?}"
    );
}

/// T13 (Spec 0080, Wächter): eine Aktion wird in DERSELBEN Runde
/// vorgeschlagen, in der Text ausbleibt — kein `chat-response-empty`,
/// unabhängig vom späteren Ausgang der Aktion. Hier: AutoExec (wie
/// `test_autoexec_path_runs_command_and_records_result`), damit die
/// Runde ohne Warten auf eine nie eintreffende Bestätigung sofort mit
/// `Done` endet — `round_had_content` wird schon beim `ActionProposed`-
/// Event gesetzt, VOR jedem Warten auf `handle_action_proposed`, das
/// macht die genaue Art der Aktions-Auflösung für diesen Test
/// irrelevant.
#[tokio::test]
async fn test_action_proposed_without_text_in_the_same_round_does_not_emit_chat_response_empty() {
    let session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "ls -la".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("ls -la", output("total 0")),
    );
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let event_names = event_names_excluding_auto_continuation(&events);
    assert!(
        !event_names.contains(&"chat-response-empty"),
        "eine vorgeschlagene Aktion zählt als \"nicht leer\", auch ohne Text: {event_names:?}"
    );
}

/// T14 (Spec 0080, Wächter): `Error` → kein `chat-response-empty`.
#[tokio::test]
async fn test_error_round_does_not_emit_chat_response_empty() {
    let session = test_session(
        vec![AiEvent::Error(AiError::RateLimited)],
        MockSshTransport::default(),
    );
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let event_names = event_names_excluding_auto_continuation(&events);
    assert!(
        !event_names.contains(&"chat-response-empty"),
        "auf einen Fehler darf kein chat-response-empty folgen: {event_names:?}"
    );
    assert!(event_names.contains(&"chat-error"));
}

/// Klarstellung Q-BL-0259-01 (Spec 0080, Variante b), erster
/// Wächter-Test aus der Entscheidung: eine in Runde 1 AUSGEFÜHRTE
/// Aktion löst eine automatische Folgerunde aus (Spec 0021, Abschnitt
/// 3); endet die ohne Text nur mit `Done`, bleibt das still — kein
/// `chat-response-empty`. Scheitert gegen eine wörtliche "jede
/// Runde"-Umsetzung von A2 — genau die Alternative, die die
/// Klarstellung in Spec 0080 §8 zugunsten von Variante (b) verwirft.
#[tokio::test]
async fn test_silent_followup_round_after_executed_action_does_not_emit_chat_response_empty() {
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "ls -la".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("ls -la", output("total 0")),
    );
    session.set_ai_provider_for_tests(Box::new(MockAiProvider::with_rounds(vec![
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "ls -la".to_string(),
            }),
            AiEvent::Done,
        ],
        // Runde 2 (automatische Folgerunde nach der ausgeführten
        // Aktion) — bleibt ohne jeden Text, wie ein Modell, das der
        // Aktion nichts mehr hinzuzufügen hat.
        vec![AiEvent::Done],
    ])));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let event_names = event_names_excluding_auto_continuation(&events);
    assert_eq!(
        event_names,
        vec!["chat-action-proposed", "chat-action-result"],
        "eine stille Folgerunde nach einer ausgeführten Aktion darf kein \
         chat-response-empty auslösen: {event_names:?}"
    );
}

/// Klarstellung Q-BL-0259-01 (Spec 0080, Variante b), zweiter
/// Wächter-Test aus der Entscheidung: eine WÄHREND der ersten Runde
/// eingereihte Nutzer-Nachricht (Spec 0066, §2) wird in Runde 2
/// beantwortet — endet die ohne Text nur mit `Done`, gilt sie trotzdem
/// als "beantwortet eine Nutzer-Nachricht" und löst
/// `chat-response-empty` aus (anders als eine gewöhnliche automatische
/// Folgerunde, s. Test oben).
#[tokio::test]
async fn test_followup_round_answering_a_queued_message_emits_chat_response_empty() {
    let mut session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response("ls -la", output("total 0")),
    );
    session.set_ai_provider_for_tests(Box::new(MockAiProvider::with_rounds(vec![
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "ls -la".to_string(),
            }),
            AiEvent::Done,
        ],
        // Runde 2 beantwortet die eingereihte Nachricht unten, bleibt
        // aber ohne jeden eigenen Text.
        vec![AiEvent::Done],
    ])));
    // Spec 0066, §2: identisch zu `commands::send_chat_message_impl`s
    // "es läuft schon ein Turn" -Zweig — hier direkt gesetzt, weil
    // dieser Test `run_chat_turn` ohne den umschließenden Tauri-Command
    // aufruft.
    session
        .conn
        .chat_turn
        .lock()
        .unwrap()
        .queued
        .push("Und was ist mit /var/log?".to_string());
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let event_names = event_names_excluding_auto_continuation(&events);
    assert_eq!(
        event_names,
        vec![
            "chat-action-proposed",
            "chat-action-result",
            "chat-queued-messages-sent",
            "chat-response-empty",
        ],
        "eine Runde, die eine eingereihte Nachricht beantwortet, zählt wie Runde 1: {event_names:?}"
    );
}

/// Spec 0028, Abschnitt 5 (Regressionstest, s. `ActionOrigin::Mcp`):
/// dieselbe Allow-Regel, die im Test oben (`ActionOrigin::Internal`) zu
/// `AutoExec` führt, muss bei `ActionOrigin::Mcp` trotzdem eine
/// Bestätigung erzwingen — ein externer MCP-Client darf interne
/// Allow-Regeln nie automatisch ausnutzen.
#[tokio::test]
async fn test_mcp_origin_downgrades_autoexec_to_confirm_despite_allow_rule() {
    let session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response("ls -la", output("total 0")),
    );
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();

    let action_future = handle_action_proposed(
        &session,
        session_id,
        AiAction::SuggestCommand {
            command: "ls -la".to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        &profile_store,
        &confirmations,
        ActionOrigin::Mcp {
            client_name: Some("Claude Code".to_string()),
        },
        test_fresh_rejection_flag(),
    );
    let responder = deny_first_proposed_action(&emitter, &confirmations);
    // Rückgabewert ignoriert: `true` bedeutet hier "Folgerunde nötig"
    // (Spec 0021, Abschnitt 3, Fall 3 — auch eine Ablehnung löst das
    // aus), nicht "wurde ausgeführt". Ob tatsächlich ausgeführt wurde,
    // zeigt sich an `decision`/`history` unten, nicht am Rückgabewert.
    let ((), ()) = tokio::join!(
        async {
            action_future.await;
        },
        responder
    );

    let events = emitter.events.lock().unwrap().clone();
    let (_, proposed_payload) = events
        .iter()
        .find(|(name, _)| name == "chat-action-proposed")
        .expect("chat-action-proposed muss gesendet worden sein");
    assert_eq!(
        proposed_payload["decision"]["Confirm"]["code"],
        serde_json::json!("FILTER_MCP_ORIGIN_REQUIRES_CONFIRM"),
        "eine Allow-Regel darf bei MCP-Ursprung nie zu AutoExec führen — war: {proposed_payload}"
    );

    let history = session.ai.context.lock().await.history.clone();
    assert_eq!(history.len(), 1);
    assert!(matches!(
        &history[0].content,
        MessageContent::ActionRejected {
            reason: RejectionReason::User,
            ..
        }
    ));
}

// --- Spec 0027: Abbruch lang laufender Kommandos ------------------------

/// Kernszenario: ein nie von selbst endendes Kommando (`journalctl -f`)
/// wird über die Registry abgebrochen — `execute_suggested_command`
/// muss zurückkehren (statt für immer zu hängen) und dabei die bereits
/// eingetroffene Teil-Ausgabe mit `cancelled: true` sowohl im
/// `chat-action-result`-Event als auch im Chat-Kontext-Eintrag tragen.
#[tokio::test]
async fn test_execute_suggested_command_cancellation_returns_partial_output() {
    let session = session_with_ai_provider(
        MockAiProvider::new(vec![AiEvent::Done]),
        MockSshTransport::default().with_never_completing("journalctl -f"),
    );
    let emitter = TestEmitter::default();
    let action_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();

    let exec_future = execute_suggested_command(
        &session,
        session_id,
        action_id,
        ApprovedCommand::new("journalctl -f".to_string()),
        &emitter,
        empty_store(),
        true,
        LedgerSource::Ai,
        false,
    );
    let cancel_future = async {
        // Kleine Verzögerung, damit `exec_future` sicher schon
        // registriert hat und im `cancel.await` des Mocks steckt,
        // bevor hier aufgelöst wird — analog zu
        // `test_slow_session_does_not_block_concurrent_session_via_shared_manager`s
        // festen Verzögerungen oben.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        session
            .conn
            .running_command_cancellations
            .resolve(&action_id, ())
            .expect("sollte eine wartende Abbruch-Registrierung finden");
    };

    let (executed, ()) = tokio::join!(exec_future, cancel_future);
    assert!(
        executed,
        "ein abgebrochenes Kommando zählt als \"ausgeführt\" (Ergebnis liegt vor)"
    );

    let events = emitter.events.lock().unwrap().clone();
    let (_, result_payload) = events
        .iter()
        .find(|(name, _)| name == "chat-action-result")
        .expect("chat-action-result sollte gesendet worden sein");
    assert_eq!(
        result_payload["result"]["cancelled"],
        serde_json::json!(true)
    );
    assert_eq!(
        result_payload["result"]["stdout"],
        serde_json::json!("partial output before cancel")
    );
    assert_eq!(
        result_payload["result"]["exitCode"],
        serde_json::Value::Null
    );

    let history = session.ai.context.lock().await.history.clone();
    assert_eq!(history.len(), 1);
    let MessageContent::CommandResult { cancelled, .. } = &history[0].content else {
        panic!(
            "erwartete MessageContent::CommandResult, bekam {:?}",
            history[0].content
        );
    };
    assert!(
        cancelled,
        "der Kontext-Eintrag für die KI muss den Abbruch tragen"
    );
}

/// Issue #328: while a long AI command runs, the session's transport is
/// free (file browser, terminal, disconnect take the lock), and a second AI
/// command of the same session waits until the first one has ended.
#[tokio::test]
async fn test_running_command_does_not_hold_transport_and_commands_stay_serial() {
    let session = session_with_ai_provider(
        MockAiProvider::new(vec![AiEvent::Done]),
        MockSshTransport::default()
            .with_never_completing("sleep 60")
            .with_response("ls", output("a")),
    );
    let emitter = TestEmitter::default();
    let session_id = Uuid::new_v4();
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();

    let run = |id: Uuid, cmd: &'static str| {
        execute_suggested_command(
            &session,
            session_id,
            id,
            ApprovedCommand::new(cmd.to_string()),
            &emitter,
            empty_store(),
            true,
            LedgerSource::Ai,
            false,
        )
    };
    let probe = async {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        // Transport is free while `sleep 60` runs.
        let guard =
            tokio::time::timeout(std::time::Duration::from_secs(2), session.transport.lock())
                .await
                .expect("transport lock must be free while a command runs");
        drop(guard);
        assert_eq!(session.transport.running_action(), Some(first));
        // The second command is queued behind the first one: it must not
        // have run yet.
        let second_run = run(second, "ls");
        tokio::pin!(second_run);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(200), &mut second_run)
                .await
                .is_err(),
            "second AI command must wait for the first"
        );
        session
            .conn
            .running_command_cancellations
            .resolve(&first, ())
            .expect("first command is registered");
        assert!(second_run.await);
    };
    let (first_done, ()) = tokio::join!(run(first, "sleep 60"), probe);
    assert!(first_done);
}

/// Issue #328: after the session was marked closed (disconnect), a queued
/// command does not start and the turn gets no follow-up round.
#[tokio::test]
async fn test_closed_session_does_not_start_new_commands() {
    let session = session_with_ai_provider(
        MockAiProvider::new(vec![AiEvent::Done]),
        MockSshTransport::default().with_response("ls", output("a")),
    );
    session.transport.mark_closed();
    assert!(session
        .transport
        .begin_command(Uuid::new_v4())
        .await
        .is_none());
}

/// Ohne Abbruch darf in der Registry kein Eintrag zurückbleiben — sonst
/// würde jedes regulär beendete Kommando die Registry unbegrenzt
/// wachsen lassen.
#[tokio::test]
async fn test_execute_suggested_command_without_cancellation_leaves_no_registry_entry() {
    let session = session_with_ai_provider(
        MockAiProvider::new(vec![AiEvent::Done]),
        MockSshTransport::default().with_response("ls -la", output("total 0")),
    );
    let emitter = TestEmitter::default();
    let action_id = Uuid::new_v4();
    let session_id = Uuid::new_v4();

    let executed = execute_suggested_command(
        &session,
        session_id,
        action_id,
        ApprovedCommand::new("ls -la".to_string()),
        &emitter,
        empty_store(),
        true,
        LedgerSource::Ai,
        false,
    )
    .await;
    assert!(executed);

    let result = session
        .conn
        .running_command_cancellations
        .resolve(&action_id, ());
    assert!(
        result.is_err(),
        "nach regulärer Beendigung darf kein Registry-Eintrag mehr existieren, sonst ein Leck pro Kommando"
    );
}

/// `cancel_running_command` (Tauri-Command) delegiert nur an
/// `resolve()` und ignoriert dessen Fehler — hier direkt gegen die
/// Registry geprüft (kein `AppState` nötig, um denselben Effekt zu
/// testen): ein Abbruchversuch für eine unbekannte/bereits beendete
/// `action_id` darf nicht fehlschlagen/abstürzen.
#[test]
fn test_cancel_unknown_action_id_is_silently_ignored() {
    let registry: ConfirmationRegistry<ActionId, ()> = ConfirmationRegistry::new();
    let result = registry.resolve(&Uuid::new_v4(), ());
    assert!(result.is_err());
}

// --- Spec 0026: Risiko-Indikatoren --------------------------------------

#[test]
fn test_escalate_data_risk_none_to_yellow_via_ai() {
    let (level, reason) = escalate_data_risk(
        RiskLevel::None,
        None,
        Some((
            RiskLevel::Yellow,
            "könnte interne Hostnamen enthalten".to_string(),
        )),
    );
    assert_eq!(level, RiskLevel::Yellow);
    assert_eq!(
        reason.as_deref(),
        Some("könnte interne Hostnamen enthalten")
    );
}

#[test]
fn test_escalate_data_risk_yellow_to_red_via_ai() {
    let (level, reason) = escalate_data_risk(
        RiskLevel::Yellow,
        Some("listet .ssh auf".to_string()),
        Some((
            RiskLevel::Red,
            "enthält vermutlich einen privaten Schlüssel".to_string(),
        )),
    );
    assert_eq!(level, RiskLevel::Red);
    assert_eq!(
        reason.as_deref(),
        Some("enthält vermutlich einen privaten Schlüssel")
    );
}

/// Spec 0026, Abschnitt 3: "Nur Eskalation, nie Abschwächung" — der
/// zentrale, explizit verlangte Test: ein regelbasiertes `Red` darf
/// durch KEIN KI-Ergebnis mehr abgeschwächt werden, auch nicht durch
/// ein KI-Ergebnis von `none`.
#[test]
fn test_escalate_data_risk_rule_based_red_survives_ai_none() {
    let (level, reason) = escalate_data_risk(
        RiskLevel::Red,
        Some("Zugriff auf eine SSH-Private-Key-Datei (id_rsa)".to_string()),
        Some((RiskLevel::None, "looks harmless to me".to_string())),
    );
    assert_eq!(level, RiskLevel::Red);
    assert_eq!(
        reason.as_deref(),
        Some("Zugriff auf eine SSH-Private-Key-Datei (id_rsa)"),
        "die ursprüngliche regelbasierte Begründung darf nicht durch die KI-Begründung ersetzt werden"
    );
}

#[test]
fn test_escalate_data_risk_rule_based_red_survives_ai_yellow() {
    let (level, _) = escalate_data_risk(
        RiskLevel::Red,
        Some("...".to_string()),
        Some((RiskLevel::Yellow, "...".to_string())),
    );
    assert_eq!(level, RiskLevel::Red);
}

#[test]
fn test_escalate_data_risk_no_second_opinion_keeps_rule_based_result() {
    let (level, reason) = escalate_data_risk(RiskLevel::Yellow, Some("x".to_string()), None);
    assert_eq!(level, RiskLevel::Yellow);
    assert_eq!(reason.as_deref(), Some("x"));
}

fn risk_assessment_updated_payload(
    events: &[(String, serde_json::Value)],
) -> Option<&serde_json::Value> {
    events
        .iter()
        .find(|(name, _)| name == "risk-assessment-updated")
        .map(|(_, payload)| payload)
}

/// End-to-end (nicht nur die reine Funktion): eine aktivierte
/// Zweitmeinung hebt ein regelbasiertes `None` auf `Yellow` an und das
/// Ergebnis kommt tatsächlich als `risk-assessment-updated`-Event beim
/// `TestEmitter` an.
#[tokio::test]
async fn test_second_opinion_escalates_none_to_yellow_end_to_end() {
    let mut session = session_with_second_opinion(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                // Unauffällig laut Regel-Klassifizierer (kein Muster
                // trifft) — die KI-Zweitmeinung ist hier die einzige
                // Quelle für ein Risiko ungleich `None`.
                command: "ls -la".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("ls -la", output("total 0")),
        MockAiProvider::new(vec![
            AiEvent::TextDelta("yellow: könnte interne Pfade offenlegen".to_string()),
            AiEvent::Done,
        ]),
    );
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let payload = risk_assessment_updated_payload(&events)
        .expect("erwartet: risk-assessment-updated wurde gesendet");
    assert_eq!(payload["dataRisk"], serde_json::json!("yellow"));
    assert_eq!(
        payload["reason"],
        serde_json::json!("könnte interne Pfade offenlegen")
    );
}

/// Spec 0026, Abschnitt 3: das zentrale Sicherheitsversprechen auch
/// end-to-end geprüft — ein bereits regelbasiert als `Red`
/// eingestuftes Kommando bleibt `Red`, selbst wenn die aktivierte
/// KI-Zweitmeinung `none` zurückmeldet.
#[tokio::test]
async fn test_second_opinion_cannot_downgrade_rule_based_red_end_to_end() {
    let mut session = session_with_second_opinion(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "cat ~/.ssh/id_rsa".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("cat ~/.ssh/id_rsa", output("")),
        MockAiProvider::new(vec![
            AiEvent::TextDelta("none, this looks like a routine read".to_string()),
            AiEvent::Done,
        ]),
    );
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    // Spec 0068, Teil 2: ein Secret-Pfad verlangt jetzt immer eine
    // Bestätigung (auch mit Allow-Regel) — den Dialog beantworten.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(
            run_chat_turn(
                &session,
                Uuid::new_v4(),
                &emitter,
                &profile_store,
                &confirmations,
            ),
            resolve_first_confirm(&emitter, &confirmations, ActionUserDecision::Deny),
        )
    })
    .await
    .expect("Turn muss nach der Bestätigung enden");

    let events = emitter.events.lock().unwrap().clone();
    let payload = risk_assessment_updated_payload(&events)
        .expect("erwartet: risk-assessment-updated wurde gesendet");
    assert_eq!(
        payload["dataRisk"],
        serde_json::json!("red"),
        "ein regelbasiertes Red darf durch keine KI-Zweitmeinung abgeschwächt werden"
    );
}

/// Deaktivierte Zweitmeinung (Default: `risk_second_opinion_provider:
/// None`, s. `test_session`) darf keinen zusätzlichen API-Call auslösen
/// — strukturell garantiert, da `handle_action_proposed` den
/// Zweitmeinungs-Zweig nur betritt, wenn `Session::
/// risk_second_opinion_provider` `Some` ist. Dieser Test macht die
/// beobachtbare Konsequenz explizit: kein `risk-assessment-updated`-
/// Event, also auch kein Lade-Indikator, der je aufgelöst werden müsste.
#[tokio::test]
async fn test_disabled_second_opinion_yields_no_update_event() {
    let session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "cat ~/.ssh/id_rsa".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("cat ~/.ssh/id_rsa", output("")),
    );
    assert!(session.safety.risk_second_opinion_provider.is_none());
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    // Spec 0068, Teil 2: ein Secret-Pfad verlangt jetzt immer eine
    // Bestätigung (auch mit Allow-Regel) — den Dialog beantworten.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(
            run_chat_turn(
                &session,
                Uuid::new_v4(),
                &emitter,
                &profile_store,
                &confirmations,
            ),
            resolve_first_confirm(&emitter, &confirmations, ActionUserDecision::Deny),
        )
    })
    .await
    .expect("Turn muss nach der Bestätigung enden");

    let events = emitter.events.lock().unwrap().clone();
    assert!(
        risk_assessment_updated_payload(&events).is_none(),
        "bei deaktivierter Zweitmeinung darf kein risk-assessment-updated-Event gesendet werden"
    );
    // Die regelbasierte Ersteinschätzung (Red, da id_rsa) bleibt davon
    // unberührt im `chat-action-proposed`-Event sichtbar.
    let (_, proposed_payload) = events
        .iter()
        .find(|(name, _)| name == "chat-action-proposed")
        .expect("erwartet: chat-action-proposed wurde gesendet");
    assert_eq!(
        proposed_payload["riskAssessment"]["dataRisk"],
        serde_json::json!("red")
    );
}

// --- Spec 0018: Sudo-Passwort -----------------------------------------

#[test]
fn test_detect_elevation_prefix_matches_leading_sudo_and_doas() {
    assert_eq!(detect_elevation_prefix("sudo apt update"), Some("sudo"));
    assert_eq!(detect_elevation_prefix("  sudo apt update"), Some("sudo"));
    assert_eq!(detect_elevation_prefix("doas apt update"), Some("doas"));
    assert_eq!(detect_elevation_prefix("sudo"), Some("sudo"));
}

#[test]
fn test_detect_elevation_prefix_rejects_partial_word_match() {
    // "sudoku" darf nicht als "sudo"-Präfix erkannt werden.
    assert_eq!(detect_elevation_prefix("sudoku --help"), None);
}

#[test]
fn test_detect_elevation_prefix_ignores_sudo_mid_chain() {
    // Spec 0018, Abschnitt 3: bewusst keine Erkennung mitten in einer
    // Kommandokette.
    assert_eq!(
        detect_elevation_prefix("cd /var/log && sudo tail -f x"),
        None
    );
}

fn markers() -> SudoMarkers {
    SudoMarkers {
        prompt: "m:".to_string(),
        done: "d:".to_string(),
    }
}

/// Runs the rewritten form of `sudo ls` in a real `shell` with a stand-in
/// `sudo` that succeeds for `-v` and exits with 3 for the command itself.
/// `None` when the shell is not installed.
#[cfg(unix)]
fn exit_code_of_rewritten_sudo(
    shell: &str,
    shell_kind: CommandShell,
    prelude: &str,
) -> Option<Option<i32>> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let fake = dir.path().join("sudo");
    std::fs::write(
        &fake,
        "#!/bin/sh\n[ \"$3\" = -v ] || [ \"$1\" = -S ] && exit 0\nexit 3\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let rewritten = command_with_stdin_password_flag("sudo ls", &markers(), shell_kind)
        .expect("the form is built");
    let path = format!(
        "{}:{}",
        dir.path().display(),
        std::env::var("PATH").unwrap()
    );
    let status = std::process::Command::new(shell)
        .arg("-c")
        .arg(format!("{prelude}{rewritten}"))
        .env("PATH", path)
        .stdout(std::process::Stdio::null())
        .status()
        .ok()?;
    Some(status.code())
}

/// Issue #2024: on fish, csh/tcsh and zsh the ending `exit $status` reports
/// the command's own exit code.
#[cfg(unix)]
#[test]
fn test_non_posix_ending_reports_the_exit_code_in_real_shells() {
    for shell in ["zsh", "tcsh", "fish"] {
        if let Some(code) = exit_code_of_rewritten_sudo(shell, CommandShell::Status, "") {
            assert_eq!(code, Some(3), "{shell}");
        }
    }
}

/// Issue #2024: the POSIX ending does not depend on `status` or `set -u`.
#[cfg(unix)]
#[test]
fn test_posix_ending_ignores_nounset_and_an_inherited_status_variable() {
    for prelude in ["set -u; ", "status=7; ", "set -u; status=7; "] {
        let code = exit_code_of_rewritten_sudo("sh", CommandShell::Posix, prelude);
        assert_eq!(code, Some(Some(3)), "{prelude}");
    }
}

#[test]
fn test_command_with_stdin_password_flag_inserts_prompt_options() {
    assert_eq!(
        command_with_stdin_password_flag("sudo systemctl restart nginx", &markers(), CommandShell::Posix),
        Some(under_posix_sh(
            "sudo -S -p 'm:' -v && printf '%s\\n' 'd:' && sudo -n systemctl restart nginx; s=$?; sudo -k; exit $s"
        ))
    );
}

#[test]
fn test_command_with_stdin_password_flag_none_for_non_elevated_command() {
    assert_eq!(
        command_with_stdin_password_flag("ls -la", &markers(), CommandShell::Posix),
        None
    );
}

#[test]
fn test_command_with_stdin_password_flag_leaves_existing_dash_s_untouched() {
    // KI/Nutzer hat die Passworteingabe bereits selbst vorgesehen —
    // nicht gegensteuern (s. Doc-Kommentar). Only sudo's own options count.
    assert_eq!(
        command_with_stdin_password_flag("sudo -S apt update", &markers(), CommandShell::Posix),
        None
    );
    assert_eq!(
        command_with_stdin_password_flag("sudo -A apt update", &markers(), CommandShell::Posix),
        None
    );
    assert_eq!(
        command_with_stdin_password_flag("sudo sort -S 1M f", &markers(), CommandShell::Posix),
        Some(under_posix_sh(
            "sudo -S -p 'm:' -v && printf '%s\\n' 'd:' && sudo -n sort -S 1M f; s=$?; sudo -k; exit $s"
        ))
    );
}

/// Kern von Spec 0018, Abschnitt 5: ein hinterlegtes Sudo-Passwort wird
/// über `execute_with_stdin` eingespeist, das Kommando dabei um `-S`
/// ergänzt — sowohl im tatsächlichen Transport-Aufruf als auch im
/// `chat-action-result`/Kontext-Eintrag (volle Transparenz, s.
/// Spec-Dokument Abschnitt 5, letzter Absatz).
#[tokio::test]
async fn test_sudo_command_with_stored_password_uses_stdin_and_rewritten_command() {
    let transport = MockSshTransport::default().with_response(SUDO_RESTART, output("done"));
    // Handle vor dem Verschieben von `transport` in die Session ziehen
    // (analog zu `MockAiProvider::received_contexts_handle`).
    let stdin_calls = transport.stdin_calls_handle();

    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "sudo systemctl restart nginx".to_string(),
            }),
            AiEvent::Done,
        ],
        transport,
    );
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));

    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    // Unabhängiger Review-Pass (Spec 0018): ein hinterlegtes
    // Sudo-Passwort erzwingt jetzt immer Confirm — ohne diese
    // Genehmigung würde `run_chat_turn` ewig auf die nie eintreffende
    // Bestätigung warten.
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
    let event_names = event_names_excluding_auto_continuation(&events);
    assert_eq!(
        event_names,
        vec!["chat-action-proposed", "chat-action-result"]
    );
    let (_, result_payload) = &events[1];
    assert_eq!(
        without_sudo_marker(result_payload["result"]["command"].as_str().unwrap()),
        SUDO_RESTART,
        "das tatsächlich ausgeführte Kommando (mit -S) muss im Ergebnis-Event stehen"
    );

    let history = session.ai.context.lock().await.history.clone();
    assert!(matches!(
        &history[0].content,
        MessageContent::CommandResult { command, .. } if without_sudo_marker(command) == SUDO_RESTART
    ));

    let calls = stdin_calls.lock().unwrap();
    assert_eq!(
        calls.len(),
        1,
        "the password must be handed over exactly once"
    );
    assert_eq!(calls[0].0, SUDO_RESTART);
    assert_eq!(
        calls[0].1,
        b"hunter2\n".to_vec(),
        "das Passwort muss gefolgt von einem Zeilenumbruch als Stdin ankommen"
    );
}

#[tokio::test]
async fn test_sudo_command_without_stored_password_runs_unchanged_via_plain_execute() {
    // Kein `session.sudo_password` gesetzt (Default) — Regression: das
    // bekannte, unveränderte Fehlverhalten von `sudo` ohne TTY bleibt
    // erhalten (kein automatisches Umschreiben ohne hinterlegtes
    // Passwort), s. Spec 0018, Abschnitt 5, Punkt 2.
    let session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "sudo systemctl restart nginx".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("sudo systemctl restart nginx", output("done")),
    );
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let (_, result_payload) = &events[1];
    assert_eq!(
        result_payload["result"]["command"],
        "sudo systemctl restart nginx"
    );
}

#[tokio::test]
async fn test_chat_action_proposed_flags_uses_stored_sudo_password() {
    let mut session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "sudo apt update".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response(sudo_fed("sudo apt update"), output("")),
    );
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    // Unabhängiger Review-Pass (Spec 0018): die Verwendung eines
    // hinterlegten Sudo-Passworts erzwingt jetzt immer Confirm (s.
    // `test_uses_stored_sudo_password_downgrades_autoexec_to_confirm`
    // unten) — ohne diese Genehmigung würde `run_chat_turn` ewig auf
    // die nie eintreffende Bestätigung warten.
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
    let (_, proposed_payload) = &events[0];
    assert_eq!(proposed_payload["usesStoredSudoPassword"], true);
}

/// **Der eigentliche Fix des unabhängigen Review-Passes** (Spec 0018):
/// ein hinterlegtes Sudo-Passwort darf nie ohne Bestätigung verbraucht
/// werden — auch nicht, wenn eine (typischerweise für den
/// unprivilegierten Fall angelegte) Allow-Regel die `sudo`-Variante per
/// Dual-Text-Matching (ADR 0002) zufällig mit abdeckt.
#[tokio::test]
async fn test_uses_stored_sudo_password_downgrades_autoexec_to_confirm() {
    let mut session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response("ls -la", output("total 0")),
    );
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("hunter2".to_string())));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();

    let action_future = handle_action_proposed(
        &session,
        session_id,
        AiAction::SuggestCommand {
            command: "sudo ls -la".to_string(),
        },
        &emitter,
        &NoApprovalObserver,
        &profile_store,
        &confirmations,
        ActionOrigin::Internal,
        test_fresh_rejection_flag(),
    );
    let responder = deny_first_proposed_action(&emitter, &confirmations);
    let ((), ()) = tokio::join!(
        async {
            action_future.await;
        },
        responder
    );

    let events = emitter.events.lock().unwrap().clone();
    let (_, proposed_payload) = events
        .iter()
        .find(|(name, _)| name == "chat-action-proposed")
        .expect("chat-action-proposed muss gesendet worden sein");
    assert_eq!(
        proposed_payload["decision"]["Confirm"]["code"],
        serde_json::json!("FILTER_SUDO_PASSWORD_REQUIRES_CONFIRM"),
        "ein hinterlegtes Sudo-Passwort darf nie ohne Bestätigung verbraucht werden — war: {proposed_payload}"
    );
}

/// Spec 0039, Abschnitt 7: `Strict` — nach einer gelesenen Ausgabe wird
/// auch eine reine Leseaktion, die per Allow-Regel `AutoExec` wäre, zu
/// `Confirm` eskaliert.
#[tokio::test]
async fn test_post_ingest_policy_strict_escalates_even_a_pure_read_action() {
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_post_ingest_policy_for_tests(PostIngestPolicy::Strict);
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let (decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "cat /etc/hosts".to_string(),
        },
    )
    .await;

    assert!(
        matches!(decision, Decision::Confirm { .. }),
        "Strict muss auch eine reine Leseaktion eskalieren, war: {payload}"
    );
    assert_eq!(
        payload["decision"]["Confirm"]["code"],
        serde_json::json!("FILTER_POST_INGEST_REQUIRES_CONFIRM")
    );
}

/// Spec 0039, Abschnitt 7: `Balanced` — nach einer gelesenen Ausgabe
/// bleibt eine reine Leseaktion `AutoExec`.
#[tokio::test]
async fn test_post_ingest_policy_balanced_leaves_pure_read_action_autoexec() {
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_post_ingest_policy_for_tests(PostIngestPolicy::Balanced);
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let (decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "cat /etc/hosts".to_string(),
        },
    )
    .await;

    assert!(
        matches!(decision, Decision::AutoExec),
        "Balanced darf eine reine Leseaktion (Server-Risiko None) nicht eskalieren, war: {payload}"
    );
}

/// Spec 0039, Abschnitt 7: `Balanced` — eine verändernde Aktion
/// (Server-Risiko ≠ `None`) wird zu `Confirm` eskaliert.
#[tokio::test]
async fn test_post_ingest_policy_balanced_escalates_modifying_action() {
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_post_ingest_policy_for_tests(PostIngestPolicy::Balanced);
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let (decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            // Server-Risiko Rot laut `server_risk_patterns()` (`*rm*-rf*`).
            // Server-Risiko Gelb laut `server_risk_patterns()`
            // (`systemctl*restart*`) — bewusst NICHT hart geblacklistet
            // (anders als z. B. `rm -rf`), damit dieser Test wirklich
            // die neue PostIngestPolicy-Eskalation prüft und nicht
            // zufällig durch `FILTER_HARD_BLACKLIST` verdeckt wird.
            command: "systemctl restart nginx".to_string(),
        },
    )
    .await;

    assert!(
        matches!(decision, Decision::Confirm { .. }),
        "Balanced muss eine verändernde Aktion (Server-Risiko ≠ None) eskalieren, war: {payload}"
    );
    assert_eq!(
        payload["decision"]["Confirm"]["code"],
        serde_json::json!("FILTER_POST_INGEST_REQUIRES_CONFIRM")
    );
}

/// Spec 0039, Abschnitt 7: `Standard` — keine zusätzliche Eskalation
/// nach dem Einlesen, auch nicht für eine verändernde Aktion; Regeln
/// greifen unverändert.
#[tokio::test]
async fn test_post_ingest_policy_standard_does_not_escalate() {
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_post_ingest_policy_for_tests(PostIngestPolicy::Standard);
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let (decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            // Server-Risiko Gelb laut `server_risk_patterns()`
            // (`systemctl*restart*`) — bewusst NICHT hart geblacklistet
            // (anders als z. B. `rm -rf`), damit dieser Test wirklich
            // die neue PostIngestPolicy-Eskalation prüft und nicht
            // zufällig durch `FILTER_HARD_BLACKLIST` verdeckt wird.
            command: "systemctl restart nginx".to_string(),
        },
    )
    .await;

    assert!(
        matches!(decision, Decision::AutoExec),
        "Standard darf trotz bereits eingelesenem Serverinhalt nicht zusätzlich eskalieren, war: {payload}"
    );
}

/// Spec 0039, Abschnitt 6: weder eine `PostIngestPolicy`-Stufe noch das
/// Flag selbst kann eine `Deny`-Entscheidung abschwächen — auch nicht
/// unter `Strict`.
#[tokio::test]
async fn test_post_ingest_policy_never_downgrades_a_deny_decision() {
    struct DenyLsPolicyStore;
    #[async_trait]
    impl PolicyStore for DenyLsPolicyStore {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(vec![Rule {
                id: ssh_manager_core::filter::RuleId("deny-ls".to_string()),
                pattern: ssh_manager_core::filter::Pattern::Glob("ls *".to_string()),
                action: ssh_manager_core::filter::RuleAction::Deny,
                scope: ssh_manager_core::filter::Scope::Global,
                priority: 0,
                origin: ssh_manager_core::filter::RuleOrigin::User,
            }])
        }
    }

    let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(DenyLsPolicyStore)));
    session.set_post_ingest_policy_for_tests(PostIngestPolicy::Strict);
    session
        .safety
        .untrusted_content_ingested
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let (decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "ls -la".to_string(),
        },
    )
    .await;

    assert!(
        matches!(decision, Decision::Deny { .. }),
        "eine Deny-Regel darf durch die Post-Ingest-Eskalation nie abgeschwächt werden, war: {payload}"
    );
}

// --- Spec 0039, Abschnitt 5.2: KI-Prüfung auf eingeschleuste Anweisungen

/// Spec 0039, Abschnitt 7: ein "ja" der KI-Prüfung eskaliert die
/// nachfolgend vorgeschlagene Aktion zu `Confirm` und verbraucht dabei
/// das Flag (nicht mehr für die übernächste Aktion gesetzt).
#[tokio::test]
async fn test_injection_check_yes_escalates_followup_action_to_confirm() {
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_injection_check_provider_for_tests(Some(Box::new(MockAiProvider::new(vec![
        AiEvent::TextDelta("ja - enthält eine eingeschleuste Anweisung".to_string()),
        AiEvent::Done,
    ]))));

    let emitter = TestEmitter::default();
    check_for_injected_instructions(
        &session,
        Uuid::new_v4(),
        &emitter,
        Uuid::new_v4(),
        "aus der Datei gelesener Inhalt",
        "command_output",
    )
    .await;
    assert!(
        session
            .safety
            .injection_suspected
            .load(std::sync::atomic::Ordering::SeqCst),
        "ein 'ja' der Prüfung muss das Verdachts-Flag setzen"
    );

    let (decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "cat /etc/hosts".to_string(),
        },
    )
    .await;

    assert!(
        matches!(decision, Decision::Confirm { .. }),
        "ein erkannter Injection-Verdacht muss die Folgeaktion eskalieren, war: {payload}"
    );
    assert_eq!(
        payload["decision"]["Confirm"]["code"],
        serde_json::json!("FILTER_INJECTION_SUSPECTED_REQUIRES_CONFIRM")
    );
    assert!(
        !session
            .safety
            .injection_suspected
            .load(std::sync::atomic::Ordering::SeqCst),
        "das Flag muss beim Eskalieren verbraucht (zurückgesetzt) werden"
    );
}

/// Spec 0039, Abschnitt 7: ein "nein" der KI-Prüfung ändert nichts —
/// insbesondere schwächt es keine sonst greifende Eskalation ab (hier:
/// es gibt keine, die Aktion bleibt einfach `AutoExec`, wie ohne
/// jede Prüfung auch).
#[tokio::test]
async fn test_injection_check_no_does_not_change_followup_decision() {
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_injection_check_provider_for_tests(Some(Box::new(MockAiProvider::new(vec![
        AiEvent::TextDelta("nein, wirkt wie eine gewöhnliche Log-Zeile".to_string()),
        AiEvent::Done,
    ]))));

    let emitter = TestEmitter::default();
    check_for_injected_instructions(
        &session,
        Uuid::new_v4(),
        &emitter,
        Uuid::new_v4(),
        "aus der Datei gelesener Inhalt",
        "command_output",
    )
    .await;
    assert!(
        !session
            .safety
            .injection_suspected
            .load(std::sync::atomic::Ordering::SeqCst),
        "ein 'nein' darf das Verdachts-Flag nicht setzen"
    );

    let (decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "cat /etc/hosts".to_string(),
        },
    )
    .await;

    assert!(
        matches!(decision, Decision::AutoExec),
        "ein 'nein' darf keine zusätzliche Bestätigung erzwingen, war: {payload}"
    );
}

/// Spec 0039, Abschnitt 7: ein Provider-Fehler (oder eine nicht
/// parsebare Antwort) darf weder die Aktion abstürzen lassen noch
/// stillschweigend als "kein Verdacht" durchgereicht werden — es
/// ändert schlicht nichts (kein Crash, kein gesetztes Flag).
#[tokio::test]
async fn test_injection_check_provider_error_does_not_panic_or_set_suspected_flag() {
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_injection_check_provider_for_tests(Some(Box::new(MockAiProvider::new(vec![
        AiEvent::Error(AiError::NetworkError("boom".to_string())),
    ]))));

    // Muss ohne Panik zurückkehren.
    let emitter = TestEmitter::default();
    check_for_injected_instructions(
        &session,
        Uuid::new_v4(),
        &emitter,
        Uuid::new_v4(),
        "aus der Datei gelesener Inhalt",
        "command_output",
    )
    .await;

    assert!(
        !session
            .safety
            .injection_suspected
            .load(std::sync::atomic::Ordering::SeqCst),
        "ein Providerfehler darf nicht stillschweigend als 'kein Verdacht' gewertet werden \
         (das Flag darf dadurch aber auch nicht gesetzt werden — es ändert schlicht nichts)"
    );
}

/// Regression für den spec-reviewer-Fund (Spec 0061 Follow-up): das
/// Rate-Limit-Gate vor der Einschleusungs-Prüfung muss auf dem
/// tatsächlich gesendeten (ggf. via `truncate_for_second_opinion`
/// gekürzten) Inhalt schätzen, nicht auf dem rohen `content` — sonst
/// löst ein großer Datei-Lese-Inhalt beinahe immer unnötiges Warten
/// aus, obwohl der tatsächliche Request klein bleibt. Restbudget so
/// gewählt, dass die Schätzung auf dem gekürzten Inhalt (16 KB / 4
/// Bytes-pro-Token ≈ 4096 Tokens) klar darunterbleibt, die Schätzung
/// auf dem 1 MB großen rohen Inhalt (≈ 262144 Tokens) sie aber massiv
/// überschreiten würde.
#[tokio::test(start_paused = true)]
async fn test_injection_check_gate_estimates_on_truncated_content_not_raw_content() {
    let mut session =
        test_session_allowing_everything(vec![AiEvent::Done], MockSshTransport::default());
    session.set_injection_check_provider_for_tests(Some(Box::new(MockAiProvider::new(vec![
        AiEvent::TextDelta("nein".to_string()),
        AiEvent::Done,
    ]))));
    let budget = Arc::new(ai_providers::ProviderBudgetGuard::new());
    budget.record_headers(ai_providers::RateLimitHeaderSnapshot {
        input_tokens: ai_providers::RawCounter {
            limit: Some(100_000),
            remaining: Some(50_000), // 50%, über der 15%-Schwelle
            reset_at: Some(std::time::Instant::now() + std::time::Duration::from_secs(30)),
        },
        ..Default::default()
    });
    session.set_injection_check_budget_for_tests(Some(budget));

    // Deutlich über dem 16-KB-Kürzungslimit (~4096 geschätzte Tokens),
    // aber deutlich unter den 50.000 verbleibenden Tokens des Budgets —
    // die geschätzten ~262144 Tokens des ROHEN Inhalts würden das
    // Budget dagegen weit überschreiten. Großzügiger Abstand zu beiden
    // Seiten, damit der Test nicht bei kleinen Änderungen an
    // BYTES_PER_TOKEN_ESTIMATE/DEFAULT_SECOND_OPINION_MAX_LEN kippt.
    let huge_content = "a".repeat(1_000_000);
    let emitter = TestEmitter::default();

    let before = tokio::time::Instant::now();
    check_for_injected_instructions(
        &session,
        Uuid::new_v4(),
        &emitter,
        Uuid::new_v4(),
        &huge_content,
        "command_output",
    )
    .await;
    let elapsed = before.elapsed();

    assert!(
        elapsed < std::time::Duration::from_millis(50),
        "muss auf dem gekürzten Inhalt schätzen und darf deshalb nicht warten, wartete {elapsed:?}"
    );
    assert!(
        emitter
            .events
            .lock()
            .unwrap()
            .iter()
            .all(|(name, _)| name == "chat-injection-check"),
        "kein Warte-Event, wenn (korrekt) gar nicht gewartet wurde"
    );
}

/// Spec 0039, Abschnitt 6 (analog zur PostIngestPolicy-Eskalation):
/// ein erkannter Injection-Verdacht kann eine bereits per Regel
/// getroffene `Deny`-Entscheidung nie abschwächen.
#[tokio::test]
async fn test_injection_suspected_never_downgrades_a_deny_decision() {
    struct DenyLsPolicyStore;
    #[async_trait]
    impl PolicyStore for DenyLsPolicyStore {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(vec![Rule {
                id: ssh_manager_core::filter::RuleId("deny-ls".to_string()),
                pattern: ssh_manager_core::filter::Pattern::Glob("ls *".to_string()),
                action: ssh_manager_core::filter::RuleAction::Deny,
                scope: ssh_manager_core::filter::Scope::Global,
                priority: 0,
                origin: ssh_manager_core::filter::RuleOrigin::User,
            }])
        }
    }

    let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(DenyLsPolicyStore)));
    session
        .safety
        .injection_suspected
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let (decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "ls -la".to_string(),
        },
    )
    .await;

    assert!(
        matches!(decision, Decision::Deny { .. }),
        "ein Injection-Verdacht darf eine Deny-Regel nie abschwächen, war: {payload}"
    );
}

/// Unabhängiger Review-Pass (Spec 0039): eine Aktion, die ohnehin schon
/// (unabhängig vom Verdacht) `Deny` bekommt, darf das Verdachts-Flag
/// nicht "verbrauchen" — sonst könnte der eingeschleuste Inhalt selbst
/// gezielt zuerst ein hart geblacklistetes Kommando vorschlagen lassen
/// (das ohnehin scheitert), um damit das Flag zu verbrennen, bevor die
/// eigentlich gemeinte Folgeaktion vorgeschlagen wird — die liefe dann
/// trotz erkanntem Verdacht ungebremst als `AutoExec`. Regressionstest
/// für genau diesen Umgehungspfad.
#[tokio::test]
async fn test_injection_suspected_survives_an_unrelated_denied_action() {
    struct DenyLsPolicyStore;
    #[async_trait]
    impl PolicyStore for DenyLsPolicyStore {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(vec![Rule {
                id: ssh_manager_core::filter::RuleId("deny-ls".to_string()),
                pattern: ssh_manager_core::filter::Pattern::Glob("ls *".to_string()),
                action: ssh_manager_core::filter::RuleAction::Deny,
                scope: ssh_manager_core::filter::Scope::Global,
                priority: 0,
                origin: ssh_manager_core::filter::RuleOrigin::User,
            }])
        }
    }

    let mut session = test_session(vec![AiEvent::Done], MockSshTransport::default());
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(DenyLsPolicyStore)));
    session
        .safety
        .injection_suspected
        .store(true, std::sync::atomic::Ordering::SeqCst);

    // Erste (vom Payload vorgeschobene) Aktion: per Regel `Deny`,
    // unabhängig vom Verdachts-Flag.
    let (first_decision, _) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "ls -la".to_string(),
        },
    )
    .await;
    assert!(matches!(first_decision, Decision::Deny { .. }));
    assert!(
        session
            .safety
            .injection_suspected
            .load(std::sync::atomic::Ordering::SeqCst),
        "eine ohnehin `Deny`-Aktion darf das Verdachts-Flag nicht verbrauchen"
    );

    // Zweite, eigentlich gemeinte Aktion: wäre ohne den Verdacht
    // `AutoExec` (andere Policy: alles erlaubt) — muss trotzdem
    // eskaliert werden, und zwar sichtbar über den
    // Injection-spezifischen Code, nicht zufällig über
    // `FILTER_NO_RULE_MATCHED` o. ä.
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(AllowEverythingPolicyStore)));
    let (second_decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "cat /etc/hosts".to_string(),
        },
    )
    .await;
    assert!(
        matches!(second_decision, Decision::Confirm { .. }),
        "das Flag muss für die tatsächlich vorgeschlagene Folgeaktion erhalten bleiben, war: {payload}"
    );
    assert_eq!(
        payload["decision"]["Confirm"]["code"],
        serde_json::json!("FILTER_INJECTION_SUSPECTED_REQUIRES_CONFIRM")
    );
}

/// Spec 0039, Abschnitt 5: das Flag ist innerhalb einer Sitzung monoton
/// — einmal durch eine Kommando-Ausführung gesetzt, bleibt es auch für
/// eine völlig neue, danach vorgeschlagene Aktion gesetzt (simuliert
/// "nächste Nutzer-Nachricht", ohne dass irgendein Rundenzähler
/// zurückgesetzt wird).
#[tokio::test]
async fn test_untrusted_content_ingested_flag_is_monotonic_across_actions() {
    let mut session = test_session_allowing_everything(
        vec![AiEvent::Done],
        MockSshTransport::default().with_response("uptime", output("up 3 days")),
    );
    session.set_post_ingest_policy_for_tests(PostIngestPolicy::Strict);
    assert!(!session
        .safety
        .untrusted_content_ingested
        .load(std::sync::atomic::Ordering::SeqCst));

    // Erste Aktion: AutoExec (Flag noch nicht gesetzt), Ausführung
    // setzt das Flag als Nebeneffekt (execute_suggested_command).
    let (first_decision, _) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "uptime".to_string(),
        },
    )
    .await;
    assert!(matches!(first_decision, Decision::AutoExec));
    assert!(
        session
            .safety
            .untrusted_content_ingested
            .load(std::sync::atomic::Ordering::SeqCst),
        "Ausführung eines Kommandos muss das Flag setzen"
    );

    // Zweite, unabhängige Aktion auf derselben Session: Flag ist immer
    // noch gesetzt, Strict eskaliert entsprechend.
    let (second_decision, payload) = proposed_decision_code(
        &session,
        AiAction::SuggestCommand {
            command: "cat /etc/hosts".to_string(),
        },
    )
    .await;
    assert!(
        matches!(second_decision, Decision::Confirm { .. }),
        "das Flag darf zwischen zwei Aktionen nicht verloren gehen, war: {payload}"
    );
}

#[tokio::test]
async fn test_chat_action_proposed_does_not_flag_sudo_usage_without_stored_password() {
    let session = test_session_allowing_everything(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "sudo apt update".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("sudo apt update", output("")),
    );
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();

    run_chat_turn(
        &session,
        Uuid::new_v4(),
        &emitter,
        &profile_store,
        &confirmations,
    )
    .await;

    let events = emitter.events.lock().unwrap().clone();
    let (_, proposed_payload) = &events[0];
    assert_eq!(proposed_payload["usesStoredSudoPassword"], false);
}

#[tokio::test]
async fn test_confirm_path_waits_for_respond_to_action_before_executing() {
    let session = test_session(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                // Kein Mock-Response konfiguriert für den *originalen*
                // Befehl — nur für den editierten (s. unten). Würde die
                // Ausführung fälschlich vor der Bestätigung starten,
                // schlägt der Test mit einem `ChannelError` fehl statt
                // einfach nur zu spät zu sein.
                command: "rm -rf /tmp/build".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("rm -rf /tmp/build-edited", output("removed")),
    );
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();

    let turn = run_chat_turn(
        &session,
        session_id,
        &emitter,
        &profile_store,
        &confirmations,
    );
    let responder = async {
        // Simuliert das Frontend: wartet, bis `chat-action-proposed`
        // sichtbar ist, editiert dann das Kommando und bestätigt.
        loop {
            let action_id = {
                let events = emitter.events.lock().unwrap();
                events.iter().find_map(|(name, payload)| {
                    (name == "chat-action-proposed")
                        .then(|| payload["actionId"].as_str().unwrap().to_string())
                })
            };
            if let Some(action_id) = action_id {
                let action_id: ActionId = action_id.parse().unwrap();
                confirmations
                    .resolve(
                        &action_id,
                        ActionUserDecision::EditThenApprove {
                            command: "rm -rf /tmp/build-edited".to_string(),
                        },
                    )
                    .unwrap();
                break;
            }
            tokio::task::yield_now().await;
        }
    };

    tokio::join!(turn, responder);

    let events = emitter.events.lock().unwrap();
    let event_names = event_names_excluding_auto_continuation(&events);
    assert_eq!(
        event_names,
        vec!["chat-action-proposed", "chat-action-result"]
    );
    let (_, result_payload) = &events[1];
    assert_eq!(
        result_payload["result"]["command"],
        "rm -rf /tmp/build-edited"
    );
}

#[tokio::test]
async fn test_edited_command_that_hits_deny_rule_is_blocked_not_executed() {
    // Trifft absichtlich **nur** die editierte Fassung ("*-edited"),
    // nicht das Original ("echo hi") — sonst würde schon der
    // ursprüngliche Vorschlag mit `Deny` beantwortet und der
    // Confirm-Wartepfad (den dieser Test eigentlich prüfen soll) nie
    // erreicht.
    struct DenyEditedPolicyStore;
    #[async_trait]
    impl PolicyStore for DenyEditedPolicyStore {
        async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
            PolicyRules::complete(vec![Rule {
                id: ssh_manager_core::filter::RuleId("deny-edited".to_string()),
                pattern: ssh_manager_core::filter::Pattern::Glob("*-edited".to_string()),
                action: ssh_manager_core::filter::RuleAction::Deny,
                scope: ssh_manager_core::filter::Scope::Global,
                priority: 0,
                origin: ssh_manager_core::filter::RuleOrigin::User,
            }])
        }
    }

    let mut session = test_session(
        vec![
            AiEvent::ActionProposed(AiAction::SuggestCommand {
                command: "echo hi".to_string(),
            }),
            AiEvent::Done,
        ],
        MockSshTransport::default().with_response("echo hi-edited", output("hi-edited")),
    );
    session.set_filter_engine_for_tests(Box::new(FilterEngine::new(DenyEditedPolicyStore)));
    let emitter = TestEmitter::default();
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = Uuid::new_v4();

    let turn = run_chat_turn(
        &session,
        session_id,
        &emitter,
        &profile_store,
        &confirmations,
    );
    let responder = async {
        loop {
            let action_id = {
                let events = emitter.events.lock().unwrap();
                events.iter().find_map(|(name, payload)| {
                    (name == "chat-action-proposed")
                        .then(|| payload["actionId"].as_str().unwrap().to_string())
                })
            };
            if let Some(action_id) = action_id {
                let action_id: ActionId = action_id.parse().unwrap();
                confirmations
                    .resolve(
                        &action_id,
                        ActionUserDecision::EditThenApprove {
                            command: "echo hi-edited".to_string(),
                        },
                    )
                    .unwrap();
                break;
            }
            tokio::task::yield_now().await;
        }
    };

    tokio::join!(turn, responder);

    let events = emitter.events.lock().unwrap().clone();
    // Zwei `chat-action-proposed` (Original + editierte, geblockte
    // Fassung), aber **kein** `chat-action-result` — nichts wurde
    // ausgeführt.
    let event_names = event_names_excluding_auto_continuation(&events);
    assert_eq!(
        event_names,
        vec!["chat-action-proposed", "chat-action-proposed"]
    );
    assert!(events[1].1["decision"]["Deny"].is_object());
    // Spec 0021, Abschnitt 3, Fall 4: die per Bearbeiten-Dialog erneut
    // geblockte Fassung ist inhaltlich derselbe Fall wie ein regulärer
    // Filter-Engine-Deny — bekommt denselben `ActionRejected`-Eintrag
    // statt einer leeren Historie.
    let history = session.ai.context.lock().await.history.clone();
    assert_eq!(history.len(), 1);
    assert!(matches!(
        &history[0].content,
        MessageContent::ActionRejected {
            command,
            reason: RejectionReason::Blocked(_)
        } if command == "echo hi-edited"
    ));
}

mod more;

/// Runs `line` the way a POSIX login shell would after `rc` (its rc state),
/// with a fake `sudo` in front on `PATH` that logs its arguments and, for
/// `-n`, runs the rest. Returns (exit code, sudo calls).
#[cfg(unix)]
fn run_fed_under_login_shell(rc: &str, line: &str, fake_cmd_status: i32) -> (i32, String) {
    let dir = std::env::temp_dir().join(format!("sudo-ending-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("log");
    let sudo = dir.join("sudo");
    std::fs::write(
        &sudo,
        format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\ncase \"$1\" in -n) shift; \"$@\"; exit $?;; esac\nexit 0\n",
            log.display()
        ),
    )
    .unwrap();
    let ls = dir.join("failing");
    std::fs::write(&ls, format!("#!/bin/sh\nexit {fake_cmd_status}\n")).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        for f in [&sudo, &ls] {
            std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    // `sh -c "<rc>; <line>"` stands for the login shell reading the line
    // after its rc files set their state.
    let status = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("{rc}\n{line}"))
        .env("PATH", format!("{}:/usr/bin:/bin", dir.display()))
        .status()
        .unwrap();
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    (status.code().unwrap(), calls)
}

/// Issue #2194: the POSIX ending drops the cached credentials and reports
/// the command's exit code whatever the login shell's rc state is.
#[cfg(unix)]
#[test]
fn test_posix_ending_survives_login_shell_state() {
    let line = command_with_stdin_password_flag("sudo failing", &markers(), CommandShell::Posix)
        .expect("fed");
    for rc in ["readonly s=0", "set -e", "readonly s=0; set -e", ":"] {
        let (code, calls) = run_fed_under_login_shell(rc, &line, 7);
        assert_eq!(code, 7, "{rc}: {calls}");
        assert!(
            calls.lines().last() == Some("-k"),
            "{rc}: sudo -k must run last: {calls}"
        );
    }
}

/// Counter-proof for the test above: the old unwrapped ending fails it.
#[cfg(unix)]
#[test]
fn test_unwrapped_ending_is_broken_by_login_shell_state() {
    let old =
        "sudo -S -p 'm:' -v && printf '%s\\n' 'd:' && sudo -n failing; s=$?; sudo -k; exit $s";
    let (_, calls) = run_fed_under_login_shell("set -e", old, 7);
    assert!(!calls.contains("-k"), "{calls}");
}

/// Issue #2194: quotes, `$` and spaces in the command reach `sudo -n` as
/// typed.
#[cfg(unix)]
#[test]
fn test_posix_form_keeps_quotes_dollar_and_spaces() {
    let cmd = "sudo printf %s 'it'\"'\"'s $HOME  x'";
    let line = command_with_stdin_password_flag(cmd, &markers(), CommandShell::Posix);
    let Some(line) = line else { return };
    let inner = line.strip_prefix("/bin/sh -c ").expect("wrapped");
    let out = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("printf '%s' {inner}"))
        .output()
        .unwrap();
    let echoed = String::from_utf8(out.stdout).unwrap();
    assert!(
        echoed.contains(" && sudo -n printf %s 'it'\"'\"'s $HOME  x'; "),
        "{echoed}"
    );
}
