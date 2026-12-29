//! Issue #271, Spec 0034 §11: „Neuer Chat" innerhalb einer bestehenden
//! Verbindung. Die SSH-Verbindung, das Terminal, der Dateibrowser, das
//! Sudo-Passwort und `untrusted_content_ingested` bleiben unangetastet; nur
//! der Chat (Zeile in `chat_sessions` und `SessionContext`) wird getauscht.

use ssh_manager_core::sync::lock_tolerating_poison;
use uuid::Uuid;

use crate::error::CommandError;
use crate::events::EventEmitter;
use crate::session::Session;
use crate::state::SessionId;
use ssh_manager_core::ai::{MessageContent, Role};

use super::generate_session_title_on_disconnect;

/// Stabiler Fehlercode: In diesem Tab läuft ein KI-Turn oder wartet eine
/// Bestätigung.
pub const NEW_CHAT_BUSY: &str = "NEW_CHAT_BUSY";

/// Stabiler Fehlercode (Issue #315): Eine Nutzer-Nachricht traf ein, während
/// „Neuer Chat" den Chat austauscht. Sie wird abgelehnt, nicht eingereiht.
pub const CHAT_SWITCHING: &str = "CHAT_SWITCHING";

/// Fehler für `send_chat_message`, wenn gerade ein „Neuer Chat" läuft.
pub fn chat_switching_error() -> CommandError {
    CommandError::with_code(
        "Die Nachricht wurde nicht gesendet: Gerade wird ein neuer Chat begonnen. \
         Bitte noch einmal senden.",
        CHAT_SWITCHING,
    )
}

/// Der `uname -a`-Banner steht seit Spec 0064 als erste, nie persistierte
/// Verlaufs-Nachricht (gefencter `<remote_system>`-Block, Rolle
/// `ActionResult`) im Kontext. Er gehört zur Verbindung, nicht zum Chat, und
/// bleibt deshalb beim Leeren erhalten — ein frischer Chat startet damit wie
/// eine frische Verbindung.
fn is_os_banner(message: &ssh_manager_core::ai::ChatMessage) -> bool {
    matches!(message.role, Role::ActionResult)
        && matches!(&message.content, MessageContent::Text(t) if t.starts_with("<remote_system>"))
}

fn busy_error() -> CommandError {
    CommandError::with_code(
        "Neuer Chat nicht möglich: Es läuft gerade eine KI-Antwort oder eine \
         Bestätigung ist offen.",
        NEW_CHAT_BUSY,
    )
}

fn is_confirmation_open(session: &Session) -> bool {
    !ssh_manager_core::sync::lock_tolerating_poison(&session.conn.open_actions).is_empty()
        || session
            .safety
            .mcp_confirmation_claim
            .load(std::sync::atomic::Ordering::SeqCst)
}

/// Gibt `chat_turn.running` und `chat_turn.swapping` wieder frei, auch bei
/// vorzeitigem Ende.
struct TurnClaim<'a>(&'a Session);

impl Drop for TurnClaim<'_> {
    fn drop(&mut self) {
        let mut turn = lock_tolerating_poison(&self.0.conn.chat_turn);
        turn.running = false;
        turn.swapping = false;
    }
}

/// Beginnt einen neuen Chat für `session`.
///
/// Ablauf: (1) Leerlauf prüfen; (2) bei persistiertem Chat den Titel des
/// alten Chats aus dem noch vollständigen Kontext erzeugen (derselbe Pfad wie
/// beim Trennen); (3) den Turn-Slot belegen, damit kein Turn dazwischen
/// startet, und noch einmal auf eine offene Bestätigung prüfen; (4) eine
/// offene KI-Rückfrage beenden, neue Zeile anlegen, alte beenden; (5) Verlauf
/// (bis auf das OS-Banner, samt der parallelen MCP-Herkunftsmarkierungen),
/// Zusammenfassung, Kontextgröße und Stopp-Flag zurücksetzen, bei einer neuen
/// Zeile auf diese umschalten und den Chat für die Beobachter wieder als noch
/// nicht angekündigt markieren (`reset_chat_announced`). Schlägt das Anlegen der
/// neuen Zeile fehl, bleiben Verlauf und Chat-Zeile unverändert (der Titel des
/// alten Chats und eine beendete KI-Rückfrage bleiben davon unberührt). Der
/// `context`-Lock wird nie über Datenbankzugriffe gehalten.
///
/// Gibt die neue `chat_sessions.id` zurück (`None` bei einem Tab ohne
/// persistierten Chat).
#[tracing::instrument(skip_all)]
pub async fn start_new_chat(
    session: &Session,
    session_id: SessionId,
    emitter: &dyn EventEmitter,
    provider_id: Option<Uuid>,
) -> Result<Option<Uuid>, CommandError> {
    if ssh_manager_core::sync::lock_tolerating_poison(&session.conn.chat_turn).running
        || is_confirmation_open(session)
    {
        return Err(busy_error());
    }

    let persisted = match (
        &session.persistence.chat_session_store,
        *session.persistence.chat_session_id.lock().await,
    ) {
        (Some(store), Some(id)) => Some((store.clone(), id)),
        _ => None,
    };

    if persisted.is_some() {
        // Wie beim Trennen (Spec 0034 §7), solange der Verlauf noch da ist.
        generate_session_title_on_disconnect(session, session_id, emitter).await;
    }

    // Belegt den Turn-Slot atomar mit der Prüfung: eine währenddessen
    // eintreffende Nutzer-Nachricht wird abgelehnt (`swapping`), weder
    // eingereiht noch ausgeführt.
    {
        let mut turn = ssh_manager_core::sync::lock_tolerating_poison(&session.conn.chat_turn);
        if turn.running {
            return Err(busy_error());
        }
        turn.running = true;
        turn.swapping = true;
    }
    let _claim = TurnClaim(session);
    if is_confirmation_open(session) {
        return Err(busy_error());
    }
    // Issue #1709: an open AI question belongs to the chat that is replaced.
    session.end_question_request();

    let new_id = if let Some((store, old_id)) = &persisted {
        let new_id = store
            .create_session(&session.server_id, provider_id)
            .await
            .map_err(|err| {
                tracing::warn!(error = %err, "new chat session creation failed");
                CommandError::with_code(
                    format!("Neuer Chat konnte nicht angelegt werden: {err}"),
                    "CHAT_NEW_SESSION_FAILED",
                )
            })?;
        if let Err(err) = store.end_or_discard(*old_id).await {
            tracing::warn!(error = %err, "chat session mark_ended failed");
        }
        Some(new_id)
    } else {
        None
    };

    // Issue #2047: the history entries that announced note changes are gone
    // with the old chat, so the model knows the snapshot in the system text
    // only; the next message announces what changed since. Record and history
    // change in one step under the record's lock, so no note entry can be
    // recorded in between (see `announce_note_changes`).
    {
        let mut announced = session.ai.announced_notes.lock().await;
        *announced = session
            .ai
            .system_context_parts
            .lock()
            .await
            .note_sections
            .clone();
        let mut chat_session_id = session.persistence.chat_session_id.lock().await;
        let mut context = session.ai.context.lock().await;
        let mut summary = session.ai.summary.lock().await;
        let mut flags =
            ssh_manager_core::sync::lock_tolerating_poison(&session.safety.mcp_origin_flags);
        // Kontext-Lock nur für diese reinen Speicheroperationen.
        context.history.retain(is_os_banner);
        session
            .ai
            .outdated_note_prefix
            .store(0, std::sync::atomic::Ordering::SeqCst);
        flags.clear();
        flags.resize(context.history.len(), false);
        *summary = None;
        // Issue #2120: commands of the old chat no longer justify a note
        // suggestion.
        session
            .ai
            .commands_since_note_update
            .store(false, std::sync::atomic::Ordering::SeqCst);
        if new_id.is_some() {
            *chat_session_id = new_id;
            // The new chat is unknown to the observers until its first
            // message emits `ChatStarted` again.
            session.reset_chat_announced();
        }
    }
    // Issue #648: the provider-reported size belongs to the old chat. Reset
    // the tracker (so compaction ignores the old ratio) and tell the UI 0.
    *lock_tolerating_poison(&session.ai.context_usage) = Default::default();
    crate::events::emit_chat_context_usage(
        emitter,
        session_id,
        0,
        session.ai.model_context_window_tokens as u64,
    );
    // Per-Chat-Zustand der laufenden Verbindung; `untrusted_content_ingested`
    // bleibt bewusst unberührt (Issue #271, Entscheidung 2), ebenso
    // `injection_suspected`/`injection_check_unavailable`.
    session
        .conn
        .auto_continue_stop
        .store(false, std::sync::atomic::Ordering::SeqCst);

    Ok(new_id)
}

// Testcode-Ausnahme zum `deny` — s. `orchestration.rs`, Modulkopf.
#[cfg(test)]
#[expect(clippy::expect_used, reason = "test code")]
mod tests {
    use super::*;
    use crate::events::TestEmitter;
    use crate::orchestration::test_support::*;
    use crate::test_support::server_note_section;
    use ssh_manager_core::ai::{AiEvent, ChatMessage};
    use std::sync::atomic::Ordering;

    fn user(text: &str) -> ChatMessage {
        ChatMessage {
            role: Role::User,
            content: MessageContent::Text(text.to_string()),
        }
    }

    fn banner() -> ChatMessage {
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::Text(
                "<remote_system>\n<source>uname -a</source>\nLinux\n</remote_system>".to_string(),
            ),
        }
    }

    async fn persisted_session() -> (
        Session,
        persistence_sqlite::SqliteChatSessionStore,
        Uuid,
        tempfile::TempDir,
    ) {
        let (session, store, id, tmp) = session_with_real_chat_persistence(
            vec![AiEvent::TextDelta("Alter Chat".to_string()), AiEvent::Done],
            MockSshTransport::default().with_response("echo hi", output("hi\n")),
        )
        .await;
        {
            let mut ctx = session.ai.context.lock().await;
            ctx.history.push(banner());
            ctx.history.push(user("erste Frage"));
        }
        *session.safety.mcp_origin_flags.lock().unwrap() = vec![false, false];
        (session, store, id, tmp)
    }

    /// Issue #2047 review: the reset of the announced notes and the clearing
    /// of the history are one step under the record's lock, so no note entry
    /// is recorded between them.
    #[tokio::test]
    async fn test_new_chat_resets_record_and_history_under_one_lock() {
        // Not persisted: no title is generated first, which reads the parts too.
        let session = test_session(Vec::new(), MockSshTransport::default());
        let emitter = TestEmitter::default();
        // Holds the context, which the new chat locks to clear the history.
        let context = session.ai.context.lock().await;
        let mut new_chat = Box::pin(start_new_chat(&session, Uuid::new_v4(), &emitter, None));
        assert!(futures::poll!(new_chat.as_mut()).is_pending());
        assert!(session.ai.announced_notes.try_lock().is_err());
        drop(context);
        new_chat.await.unwrap();
    }

    /// Issue #2047: the note-change entries leave with the old chat, so the
    /// record of what the model was told goes back to the snapshot in the
    /// system text; the next message announces the difference again.
    #[tokio::test]
    async fn test_new_chat_resets_the_announced_notes_to_the_system_text_snapshot() {
        let (session, _store, _old_id, _tmp) = persisted_session().await;
        let snapshot = vec![server_note_section(session.server_id, "web-1", "ALT")];
        let newer = vec![server_note_section(session.server_id, "web-1", "NEU")];
        session.ai.system_context_parts.lock().await.note_sections = snapshot.clone();
        *session.ai.announced_notes.lock().await = newer.clone();
        // As after a resume: nothing of the new chat is outdated.
        session.ai.outdated_note_prefix.store(9, Ordering::SeqCst);

        start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
            .await
            .unwrap();

        assert_eq!(*session.ai.announced_notes.lock().await, snapshot);
        assert_eq!(session.ai.outdated_note_prefix.load(Ordering::SeqCst), 0);
        assert!(
            crate::orchestration::announce_note_changes(
                &session,
                std::future::ready(newer.to_vec()),
                crate::orchestration::HistoryPlacement::Append { persist: true }
            )
            .await
        );
    }

    /// Issue #1507: after "new chat" the events carry no chat id until the
    /// first message of the new chat announces it (never an unannounced id).
    #[tokio::test]
    async fn test_new_chat_resets_the_announcement_of_the_chat_id() {
        use crate::activity::{
            ActivityEvent, ActivityEventKind, ActivityHub, ActivityObserver, ActivityReporting,
            ActivitySessionKind, ActivitySource, ConnectionChange, ServerSnapshot,
        };
        struct Rec(std::sync::Mutex<Vec<ActivityEvent>>);
        impl ActivityObserver for Rec {
            fn on_event(&self, event: &ActivityEvent) {
                self.0.lock().unwrap().push(event.clone());
            }
        }
        let rec = std::sync::Arc::new(Rec(std::sync::Mutex::new(Vec::new())));
        let hub = std::sync::Arc::new(ActivityHub::new_inline_for_tests(vec![rec.clone()]));
        let (session, _store, old_id, _tmp) = persisted_session().await;
        let session = session.with_activity_reporting(ActivityReporting::new(
            &hub,
            "runtime-1".into(),
            ServerSnapshot {
                id: "srv".into(),
                name: "Test".into(),
                host: "example.test".into(),
                port: 22,
                user: "deploy".into(),
                group_ids: vec![],
                group_names: vec![],
                tags: vec![],
            },
        ));
        session
            .emit_session_started(ActivitySessionKind::Terminal, None)
            .await;
        session.emit_chat_started_once().await;
        let new_id = start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
            .await
            .unwrap()
            .unwrap();
        session
            .emit_connection(ConnectionChange::Reconnected, ActivitySource::User)
            .await;
        session.emit_chat_started_once().await;
        session
            .emit_connection(ConnectionChange::Reconnected, ActivitySource::User)
            .await;
        let events = rec.0.lock().unwrap().clone();
        let ids: Vec<_> = events
            .iter()
            .map(|e| e.session.chat_session_id.clone())
            .collect();
        let (a, b) = (Some(old_id.to_string()), Some(new_id.to_string()));
        assert_eq!(ids, [None, a, None, b.clone(), b], "{events:?}");
        assert!(matches!(
            events[3].kind,
            ActivityEventKind::ChatStarted { .. }
        ));
    }

    /// Issue #1562: `emit_chat_started_once` running concurrently with "new
    /// chat" never leaves the announcement and the current chat apart: the
    /// payload id equals the envelope id, and after the next message the
    /// last announced id is the current one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn test_chat_started_racing_with_new_chat_announces_the_current_id() {
        use crate::activity::{
            ActivityEvent, ActivityEventKind, ActivityHub, ActivityObserver, ActivityReporting,
            ActivitySessionKind, ServerSnapshot,
        };
        struct Rec(std::sync::Mutex<Vec<ActivityEvent>>);
        impl ActivityObserver for Rec {
            fn on_event(&self, event: &ActivityEvent) {
                self.0.lock().unwrap().push(event.clone());
            }
        }
        let rec = std::sync::Arc::new(Rec(std::sync::Mutex::new(Vec::new())));
        let hub = std::sync::Arc::new(ActivityHub::new_inline_for_tests(vec![rec.clone()]));
        let (session, _store, _old_id, _tmp) = persisted_session().await;
        let session = std::sync::Arc::new(session.with_activity_reporting(ActivityReporting::new(
            &hub,
            "runtime-1".into(),
            ServerSnapshot {
                id: "srv".into(),
                name: "Test".into(),
                host: "example.test".into(),
                port: 22,
                user: "deploy".into(),
                group_ids: vec![],
                group_names: vec![],
                tags: vec![],
            },
        )));
        session
            .emit_session_started(ActivitySessionKind::Terminal, None)
            .await;
        for round in 0..300 {
            let emitter = {
                let session = session.clone();
                tokio::spawn(async move {
                    session.emit_chat_started_once().await;
                })
            };
            let new_chat = {
                let session = session.clone();
                tokio::spawn(async move {
                    start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
                        .await
                        .unwrap()
                })
            };
            emitter.await.unwrap();
            let new_id = new_chat.await.unwrap().expect("new row");
            // The first message of the (new) chat.
            session.emit_chat_started_once().await;
            let events = rec.0.lock().unwrap().clone();
            let announced: Vec<_> = events
                .iter()
                .filter_map(|e| match &e.kind {
                    ActivityEventKind::ChatStarted { chat_session_id } => {
                        Some((chat_session_id.clone(), e.session.chat_session_id.clone()))
                    }
                    _ => None,
                })
                .collect();
            for (payload, envelope) in &announced {
                assert_eq!(Some(payload), envelope.as_ref(), "round {round}");
            }
            assert_eq!(
                announced.last().map(|(id, _)| id.clone()),
                Some(new_id.to_string()),
                "round {round}: {announced:?}"
            );
        }
    }

    /// Issue #1562: deterministic interleaving (tokio's mutex is FIFO on a
    /// current-thread runtime). The emitter waits for the chat id lock, "new
    /// chat" queues behind it and swaps the id while the emitter has not run:
    /// the announcement must carry one id in payload and envelope, and the
    /// next message must announce the new id.
    #[tokio::test(flavor = "current_thread")]
    async fn test_chat_started_waiting_on_the_lock_while_new_chat_swaps_the_id() {
        use crate::activity::{
            ActivityEvent, ActivityEventKind, ActivityHub, ActivityObserver, ActivityReporting,
            ActivitySessionKind, ServerSnapshot,
        };
        struct Rec(std::sync::Mutex<Vec<ActivityEvent>>);
        impl ActivityObserver for Rec {
            fn on_event(&self, event: &ActivityEvent) {
                self.0.lock().unwrap().push(event.clone());
            }
        }
        let rec = std::sync::Arc::new(Rec(std::sync::Mutex::new(Vec::new())));
        let hub = std::sync::Arc::new(ActivityHub::new_inline_for_tests(vec![rec.clone()]));
        let (session, _store, _old_id, _tmp) = persisted_session().await;
        let session = std::sync::Arc::new(session.with_activity_reporting(ActivityReporting::new(
            &hub,
            "runtime-1".into(),
            ServerSnapshot {
                id: "srv".into(),
                name: "Test".into(),
                host: "example.test".into(),
                port: 22,
                user: "deploy".into(),
                group_ids: vec![],
                group_names: vec![],
                tags: vec![],
            },
        )));
        session
            .emit_session_started(ActivitySessionKind::Terminal, None)
            .await;
        let new_id = Uuid::new_v4();
        let guard = session.persistence.chat_session_id.lock().await;
        let emitter = {
            let session = session.clone();
            tokio::spawn(async move { session.emit_chat_started_once().await })
        };
        tokio::task::yield_now().await;
        let swapper = {
            let session = session.clone();
            tokio::spawn(async move {
                let mut id = session.persistence.chat_session_id.lock().await;
                *id = Some(new_id);
                session.reset_chat_announced();
            })
        };
        tokio::task::yield_now().await;
        drop(guard);
        emitter.await.unwrap();
        swapper.await.unwrap();
        session.emit_chat_started_once().await;
        let events = rec.0.lock().unwrap().clone();
        let announced: Vec<_> = events
            .iter()
            .filter_map(|e| match &e.kind {
                ActivityEventKind::ChatStarted { chat_session_id } => {
                    Some((chat_session_id.clone(), e.session.chat_session_id.clone()))
                }
                _ => None,
            })
            .collect();
        for (payload, envelope) in &announced {
            assert_eq!(Some(payload), envelope.as_ref(), "{announced:?}");
        }
        assert_eq!(
            announced.last().map(|(id, _)| id.clone()),
            Some(new_id.to_string()),
            "{announced:?}"
        );
    }

    #[tokio::test]
    async fn test_new_chat_ends_old_row_titles_it_and_switches_to_a_new_row() {
        let (session, store, old_id, _tmp) = persisted_session().await;
        store
            .append_message(old_id, &user("erste Frage"))
            .await
            .unwrap();

        let new_id = start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
            .await
            .unwrap()
            .expect("persisted tab gets a new row");

        assert_ne!(new_id, old_id);
        assert_eq!(
            *session.persistence.chat_session_id.lock().await,
            Some(new_id)
        );
        let rows = store
            .list_sessions_for_server(&session.server_id)
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        let old = rows.iter().find(|r| r.id == old_id).unwrap();
        assert!(old.ended_at.is_some());
        assert_eq!(old.title.as_deref(), Some("Alter Chat"));
        let new = rows.iter().find(|r| r.id == new_id).unwrap();
        assert!(new.ended_at.is_none());
        // History is empty apart from the connection's OS banner.
        let ctx = session.ai.context.lock().await;
        assert_eq!(ctx.history.len(), 1);
        assert!(is_os_banner(&ctx.history[0]));
        assert_eq!(session.safety.mcp_origin_flags.lock().unwrap().len(), 1);
        assert!(session.ai.summary.lock().await.is_none());
        assert!(!session.conn.chat_turn.lock().unwrap().running);
    }

    #[tokio::test]
    async fn test_new_chat_resets_the_note_suggestion_gate() {
        let (session, _store, _old_id, _tmp) = persisted_session().await;
        session
            .ai
            .commands_since_note_update
            .store(true, Ordering::SeqCst);

        start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
            .await
            .unwrap();

        assert!(!session.ai.commands_since_note_update.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn test_new_chat_resets_context_usage_and_emits_zero() {
        let (session, _store, _old_id, _tmp) = persisted_session().await;
        session
            .ai
            .context_usage
            .lock()
            .unwrap()
            .record(90_000, 40_000);
        assert!(session.ai.context_usage.lock().unwrap().ratio() > 2.0);
        let emitter = TestEmitter::default();
        let sid = Uuid::new_v4();

        start_new_chat(&session, sid, &emitter, None).await.unwrap();

        let tracker = session.ai.context_usage.lock().unwrap().clone();
        assert_eq!(tracker, crate::compaction::ContextUsageTracker::default());
        assert_eq!(tracker.last_input_tokens, None);
        assert_eq!(tracker.ratio(), 1.0);
        let events = emitter.events.lock().unwrap();
        let usage: Vec<_> = events
            .iter()
            .filter(|(name, _)| name == "chat-context-usage")
            .collect();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].1["inputTokens"], 0);
        assert_eq!(
            usage[0].1["windowTokens"],
            session.ai.model_context_window_tokens as u64
        );
    }

    #[tokio::test]
    async fn test_new_chat_discards_old_row_without_messages() {
        let (session, store, old_id, _tmp) = persisted_session().await;

        let new_id = start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
            .await
            .unwrap()
            .expect("persisted tab gets a new row");

        let rows = store
            .list_sessions_for_server(&session.server_id)
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, new_id);
        assert!(rows.iter().all(|r| r.id != old_id));
    }

    #[tokio::test]
    async fn test_new_chat_keeps_untrusted_flag_and_connection() {
        let (session, _store, _old_id, _tmp) = persisted_session().await;
        session
            .safety
            .untrusted_content_ingested
            .store(true, Ordering::SeqCst);
        session
            .safety
            .injection_suspected
            .store(true, Ordering::SeqCst);
        session
            .safety
            .injection_check_unavailable
            .store(true, Ordering::SeqCst);

        start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
            .await
            .unwrap();

        assert!(session
            .safety
            .untrusted_content_ingested
            .load(Ordering::SeqCst));
        assert!(session.safety.injection_suspected.load(Ordering::SeqCst));
        assert!(session
            .safety
            .injection_check_unavailable
            .load(Ordering::SeqCst));
        // Same transport, still usable.
        let out = session
            .transport
            .lock()
            .await
            .execute("echo hi")
            .await
            .unwrap();
        assert_eq!(out.stdout, b"hi\n".to_vec());
    }

    #[tokio::test]
    async fn test_new_chat_is_refused_while_turn_runs_or_confirmation_pending() {
        for pending in [false, true] {
            let (session, store, old_id, _tmp) = persisted_session().await;
            if pending {
                session
                    .conn
                    .open_actions
                    .lock()
                    .unwrap()
                    .insert(Uuid::new_v4(), crate::session::ConfirmationOrigin::Chat);
            } else {
                session.conn.chat_turn.lock().unwrap().running = true;
            }

            let err = start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
                .await
                .unwrap_err();

            assert_eq!(err.code, Some(NEW_CHAT_BUSY));
            assert_eq!(
                *session.persistence.chat_session_id.lock().await,
                Some(old_id)
            );
            assert_eq!(session.ai.context.lock().await.history.len(), 2);
            let rows = store
                .list_sessions_for_server(&session.server_id)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert!(rows[0].ended_at.is_none());
            assert!(rows[0].title.is_none());
        }
    }

    #[tokio::test]
    async fn test_new_chat_releases_turn_slot_and_swap_flag_afterwards() {
        let (session, _store, _old_id, _tmp) = persisted_session().await;
        start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
            .await
            .unwrap();
        let turn = session.conn.chat_turn.lock().unwrap();
        assert!(!turn.running && !turn.swapping && turn.queued.is_empty());
    }

    #[tokio::test]
    async fn test_new_chat_in_local_tab_only_clears_context() {
        let session = test_session(vec![AiEvent::Done], MockSshTransport::default());
        session.ai.context.lock().await.history.push(user("hallo"));
        *session.safety.mcp_origin_flags.lock().unwrap() = vec![false];

        let result = start_new_chat(&session, Uuid::new_v4(), &TestEmitter::default(), None)
            .await
            .unwrap();

        assert_eq!(result, None);
        assert!(session.ai.context.lock().await.history.is_empty());
        assert_eq!(*session.persistence.chat_session_id.lock().await, None);
        assert!(session.persistence.chat_session_store.is_none());
    }
}
