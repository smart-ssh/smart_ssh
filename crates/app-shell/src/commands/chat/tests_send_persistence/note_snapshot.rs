//! Issue #2047 (Spec 0064, Part 8): the note snapshot in the system text and
//! the note-change history entries, through the send path.

use super::*;

/// Issue #2047 review: a note change before a retry is announced in front of
/// the user text (behind it the next retry would be refused), the retry sees
/// the new note, the system text of every request stays byte-identical and
/// the second retry extends the first one's history.
#[tokio::test]
async fn test_retry_after_a_note_change_stays_possible_and_keeps_the_cached_prefix() {
    let _guard = lock_async().await;
    let app = test_app();
    let handle = app.handle();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    gate.notify_one();
    let mut session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate,
        contexts: contexts.clone(),
    }));
    let profile_store = InMemoryProfileStore::default();
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();

    crate::local_server::save_notes(handle, "NOTIZ-EINS").unwrap();
    send_chat_message_impl(
        handle,
        &emitter,
        &session,
        uuid::Uuid::new_v4(),
        "hallo".to_string(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    )
    .await
    .unwrap();
    let history_len = session.ai.context.lock().await.history.len();

    crate::local_server::save_notes(handle, "NOTIZ-ZWEI").unwrap();
    for _ in 0..2 {
        retry_chat_turn_impl(
            handle,
            &emitter,
            &session,
            uuid::Uuid::new_v4(),
            &profile_store,
            &policy_store,
            &confirmations,
        )
        .await
        .expect("a retry must stay possible after a note change");
    }
    crate::local_server::save_notes(handle, "").unwrap();

    let ctx = session.ai.context.lock().await;
    assert_eq!(ctx.history.len(), history_len + 1);
    assert!(matches!(
        ctx.history.last(),
        Some(ChatMessage { role: Role::User, content: MessageContent::Text(t) }) if t == "hallo"
    ));
    let sent = contexts.lock().unwrap();
    assert_eq!(sent.len(), 3);
    for pair in sent.windows(2) {
        assert_eq!(pair[0].system_context, pair[1].system_context);
    }
    let announced_in = |h: &[ChatMessage]| {
        h.iter()
            .filter(|m| matches!(&m.content, MessageContent::Text(t) if t.contains("<note_change>") && t.contains("NOTIZ-ZWEI")))
            .count()
    };
    assert_eq!(announced_in(&sent[0].history), 0);
    assert_eq!(announced_in(&sent[1].history), 1);
    assert!(matches!(
        sent[1].history.last(),
        Some(ChatMessage {
            role: Role::User,
            ..
        })
    ));
    assert!(sent[2].history.starts_with(&sent[1].history));
    assert_eq!(announced_in(&sent[2].history), 1);
}

/// Issue #2047 review: only the first request of a retry repeats the last user
/// text. A turn queued behind it appends its note change after what is already
/// in the history, so the earlier request stays a prefix.
#[tokio::test]
async fn test_message_queued_behind_a_retry_appends_its_note_change() {
    let _guard = lock_async().await;
    let app = test_app();
    let handle = app.handle();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate: gate.clone(),
        contexts: contexts.clone(),
    }));
    session.ai.context.lock().await.history.push(ChatMessage {
        role: Role::User,
        content: MessageContent::Text("hallo".to_string()),
    });
    let profile_store = InMemoryProfileStore::default();
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let session_id = uuid::Uuid::new_v4();

    crate::local_server::save_notes(handle, "NOTIZ-EINS").unwrap();
    let retry = retry_chat_turn_impl(
        handle,
        &emitter,
        &session,
        session_id,
        &profile_store,
        &policy_store,
        &confirmations,
    );
    let queued = async {
        while contexts.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        crate::local_server::save_notes(handle, "NOTIZ-ZWEI").unwrap();
        send_chat_message_impl(
            handle,
            &emitter,
            &session,
            session_id,
            "zweite".to_string(),
            None,
            &profile_store,
            &policy_store,
            &confirmations,
        )
        .await
        .unwrap();
        gate.notify_waiters();
    };
    let both = Box::pin(async { tokio::join!(retry, queued) });
    let (retried, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), both)
        .await
        .expect("both turns must end");
    crate::local_server::save_notes(handle, "").unwrap();
    retried.unwrap();

    let sent = contexts.lock().unwrap();
    assert_eq!(sent.len(), 2);
    assert!(sent[1].history.starts_with(&sent[0].history));
    let added = &sent[1].history[sent[0].history.len()..];
    assert_eq!(added.len(), 2);
    assert!(
        matches!(&added[0].content, MessageContent::Text(t) if t.contains("<note_change>") && t.contains("NOTIZ-ZWEI"))
    );
    assert!(matches!(&added[1].content, MessageContent::Text(t) if t == "zweite"));
}

/// A store in which the server note is edited right after its second read,
/// which is the one for the prompt of the message being sent.
struct EditedAfterPromptReadStore {
    inner: InMemoryProfileStore,
    reads: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl ProfileStore for EditedAfterPromptReadStore {
    async fn get_server(&self, id: &ServerId) -> ssh_manager_core::profiles::ProfileResult<Server> {
        let server = self.inner.get_server(id).await;
        if self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            for server in self.inner.servers.lock().unwrap().values_mut() {
                server.notes = "NOTIZ-NEUER".to_string();
            }
        }
        server
    }
    async fn get_group(
        &self,
        id: &ssh_manager_core::profiles::GroupId,
    ) -> ssh_manager_core::profiles::ProfileResult<ssh_manager_core::profiles::Group> {
        self.inner.get_group(id).await
    }
    async fn list_servers(&self) -> ssh_manager_core::profiles::ProfileResult<Vec<Server>> {
        self.inner.list_servers().await
    }
    async fn list_groups(
        &self,
    ) -> ssh_manager_core::profiles::ProfileResult<Vec<ssh_manager_core::profiles::Group>> {
        self.inner.list_groups().await
    }
    async fn create_group(
        &self,
        group: &ssh_manager_core::profiles::Group,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.create_group(group).await
    }
    async fn update_group(
        &self,
        group: &ssh_manager_core::profiles::Group,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.update_group(group).await
    }
    async fn delete_group(
        &self,
        id: &ssh_manager_core::profiles::GroupId,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.delete_group(id).await
    }
    async fn create_server(
        &self,
        server: &Server,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.create_server(server).await
    }
    async fn update_server(
        &self,
        server: &Server,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.update_server(server).await
    }
    async fn delete_server(&self, id: &ServerId) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.delete_server(id).await
    }
    async fn record_note_revision(
        &self,
        revision: &ssh_manager_core::profiles::NoteRevision,
    ) -> ssh_manager_core::profiles::ProfileResult<()> {
        self.inner.record_note_revision(revision).await
    }
    async fn list_note_revisions(
        &self,
        target: ssh_manager_core::profiles::NoteTarget,
    ) -> ssh_manager_core::profiles::ProfileResult<Vec<ssh_manager_core::profiles::NoteRevision>>
    {
        self.inner.list_note_revisions(target).await
    }
}

/// Issue #2047 review: the announcement compares the notes as stored then,
/// not as read earlier for the prompt.
#[tokio::test]
async fn test_note_edited_during_the_prompt_build_is_announced_with_this_message() {
    let _guard = lock_async().await;
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let server_id = ServerId::new();
    let session = test_session(server_id);
    let store = EditedAfterPromptReadStore {
        inner: InMemoryProfileStore::default().with_server(
            app_logic::test_support::ServerBuilder::new()
                .id(server_id)
                .notes("NOTIZ-ALT")
                .build(),
        ),
        reads: Default::default(),
    };

    send_chat_message_impl(
        app.handle(),
        &TestEmitter::default(),
        &session,
        uuid::Uuid::new_v4(),
        "hallo".to_string(),
        None,
        &store,
        &policy_store,
        &ConfirmationRegistry::new(),
    )
    .await
    .unwrap();

    let ctx = session.ai.context.lock().await;
    assert!(format!("{:?}", ctx.history).contains("NOTIZ-NEUER"));
}

/// Proposes `echo next` once, then only ends the rounds.
struct ProposeOnceProvider {
    contexts: Arc<std::sync::Mutex<Vec<SessionContext>>>,
}
impl AiProvider for ProposeOnceProvider {
    fn send(
        &self,
        context: RedactedContext,
    ) -> std::pin::Pin<Box<dyn futures::Stream<Item = AiEvent> + Send>> {
        let mut contexts = self.contexts.lock().unwrap();
        let first = contexts.is_empty();
        contexts.push(context.into_parts());
        let mut events = vec![AiEvent::Done];
        if first {
            events.insert(
                0,
                AiEvent::ActionProposed(ssh_manager_core::profiles::AiAction::SuggestCommand {
                    command: "echo next".to_string(),
                }),
            );
        }
        Box::pin(futures::stream::iter(events))
    }
}

/// Changes the local note and presses Stop when the follow-up round starts,
/// after the queued message went into the history and before the request.
struct StopOnContinuation<'a, R: tauri::Runtime> {
    inner: TestEmitter,
    session: &'a Session,
    app: &'a AppHandle<R>,
}
impl<R: tauri::Runtime> EventEmitter for StopOnContinuation<'_, R> {
    fn emit_event(&self, event: &str, payload: serde_json::Value) {
        if event == app_logic::event_names::CHAT_AUTO_CONTINUATION_STARTED {
            crate::local_server::save_notes(self.app, "NOTIZ-ZWEI").unwrap();
            self.session.request_auto_continue_stop();
        }
        self.inner.emit_event(event, payload);
    }
}

/// Issue #2047 review: a turn that continues only for an injected message that
/// was never sent has no new text; its note entry goes in front of that
/// message, which stays last and retryable.
#[tokio::test]
async fn test_note_change_before_an_unsent_injected_message_keeps_it_last() {
    let _guard = lock_async().await;
    let app = test_app();
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_ai_provider_for_tests(Box::new(ProposeOnceProvider {
        contexts: contexts.clone(),
    }));
    let profile_store = InMemoryProfileStore::default();
    let confirmations = ConfirmationRegistry::new();
    let emitter = StopOnContinuation {
        inner: TestEmitter::default(),
        session: &session,
        app: app.handle(),
    };
    crate::local_server::save_notes(app.handle(), "NOTIZ-EINS").unwrap();

    let send = send_chat_message_impl(
        app.handle(),
        &emitter,
        &session,
        uuid::Uuid::new_v4(),
        "hallo".to_string(),
        None,
        &profile_store,
        &policy_store,
        &confirmations,
    );
    let decide = async {
        let id = loop {
            let pending = emitter
                .inner
                .events
                .lock()
                .unwrap()
                .iter()
                .find_map(|(n, p)| {
                    (n == "chat-action-proposed" && p["decision"].get("Confirm").is_some())
                        .then(|| p["actionId"].as_str().unwrap().to_string())
                });
            if let Some(id) = pending {
                break id;
            }
            tokio::task::yield_now().await;
        };
        lock_tolerating_poison(&session.conn.chat_turn)
            .queued
            .push("zweite".to_string());
        let _ = confirmations.resolve(&id.parse().unwrap(), ActionUserDecision::Deny);
    };
    let (result, ()) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Box::pin(async { tokio::join!(send, decide) }),
    )
    .await
    .expect("the turn must end");
    crate::local_server::save_notes(app.handle(), "").unwrap();
    result.unwrap();

    let sent = contexts.lock().unwrap();
    assert_eq!(sent.len(), 2, "the stopped request is not sent");
    let history = &sent[1].history;
    assert!(matches!(
        history.last(),
        Some(ChatMessage { role: Role::User, content: MessageContent::Text(t) }) if t == "zweite"
    ));
    assert!(format!("{:?}", history[history.len() - 2]).contains("NOTIZ-ZWEI"));
}

/// Sends one message per entry of `notes`, each with that server note stored,
/// and returns the requests handed to the provider.
async fn send_with_notes<R: tauri::Runtime>(
    handle: &tauri::AppHandle<R>,
    session: &Session,
    contexts: &std::sync::Mutex<Vec<SessionContext>>,
    notes: &[&str],
) -> Vec<SessionContext> {
    let dir = tempfile::tempdir().unwrap();
    let policy_store =
        persistence_sqlite::SqliteProfileStore::connect_plaintext(&dir.path().join("t.db"))
            .await
            .unwrap()
            .policy_store();
    let profile_store = InMemoryProfileStore::default();
    let emitter = TestEmitter::default();
    let confirmations = ConfirmationRegistry::new();
    let before = contexts.lock().unwrap().len();
    for note in notes {
        crate::local_server::save_notes(handle, note).unwrap();
        send_chat_message_impl(
            handle,
            &emitter,
            session,
            uuid::Uuid::new_v4(),
            "hallo".to_string(),
            None,
            &profile_store,
            &policy_store,
            &confirmations,
        )
        .await
        .unwrap();
    }
    crate::local_server::save_notes(handle, "").unwrap();
    contexts.lock().unwrap()[before..].to_vec()
}

/// A local session whose system text holds `note`, as built at connect.
async fn session_connected_with_note(
    note: &str,
) -> (Session, Arc<std::sync::Mutex<Vec<SessionContext>>>) {
    let contexts = Arc::new(std::sync::Mutex::new(Vec::new()));
    let gate = Arc::new(tokio::sync::Notify::new());
    gate.notify_one();
    let mut session = test_session(app_logic::dto::LOCAL_SERVER_ID);
    session.set_ai_provider_for_tests(Box::new(GatedRecordingProvider {
        gate,
        contexts: contexts.clone(),
    }));
    let sections = app_logic::connect::session_builder::current_note_sections(
        &session.server_id,
        "local",
        note,
        &InMemoryProfileStore::default(),
    )
    .await;
    session.ai.system_context_parts.lock().await.note_sections = sections.clone();
    *session.ai.announced_notes.lock().await = sections;
    session
        .ai
        .note_snapshot_open
        .store(true, std::sync::atomic::Ordering::SeqCst);
    (session, contexts)
}

fn has_note_entry(context: &SessionContext) -> bool {
    format!("{:?}", context.history).contains("<note_change>")
}

/// Issue #2047: a note changed or removed before the first request is only
/// used in its current state; from that request on the system text is frozen.
#[tokio::test]
async fn test_note_changed_before_the_first_message_is_only_sent_in_its_current_state() {
    let _guard = lock_async().await;
    let app = test_app();
    for current in ["NOTIZ-NEU", ""] {
        let (session, contexts) = session_connected_with_note("NOTIZ-ALT").await;

        let sent = send_with_notes(
            app.handle(),
            &session,
            &contexts,
            &[current, "NOTIZ-SPAETER"],
        )
        .await;

        assert_eq!(sent.len(), 2);
        assert!(!format!("{:?}", sent[0]).contains("NOTIZ-ALT"));
        assert_eq!(
            sent[0].system_context.contains("NOTIZ-NEU"),
            current == "NOTIZ-NEU"
        );
        assert!(!has_note_entry(&sent[0]));
        assert_eq!(sent[1].system_context, sent[0].system_context);
        assert!(has_note_entry(&sent[1]));
    }
}

/// Issue #2047: the first message after "New chat" likewise uses the current
/// note only, not the one the old chat's system text held.
#[tokio::test]
async fn test_note_changed_before_the_first_message_of_a_new_chat_is_only_sent_in_its_current_state(
) {
    let _guard = lock_async().await;
    let app = test_app();
    for current in ["NOTIZ-NEU", ""] {
        let (session, contexts) = session_connected_with_note("NOTIZ-ALT").await;
        send_with_notes(app.handle(), &session, &contexts, &["NOTIZ-ALT"]).await;

        app_logic::orchestration::start_new_chat(
            &session,
            uuid::Uuid::new_v4(),
            &TestEmitter::default(),
            None,
        )
        .await
        .unwrap();
        let sent = send_with_notes(app.handle(), &session, &contexts, &[current]).await;

        assert_eq!(sent.len(), 1);
        assert!(!format!("{:?}", sent[0]).contains("NOTIZ-ALT"));
        assert_eq!(
            sent[0].system_context.contains("NOTIZ-NEU"),
            current == "NOTIZ-NEU"
        );
        assert!(!has_note_entry(&sent[0]));
    }
}

/// Issue #2047: a first message stopped before its request goes out leaves the
/// snapshot open, so a note changed afterwards is used in its current state.
#[tokio::test]
async fn test_stopped_first_send_leaves_the_note_snapshot_open() {
    let _guard = lock_async().await;
    let app = test_app();
    let handle = app.handle();
    let (session, contexts) = session_connected_with_note("NOTIZ-ALT").await;
    // The pacing wait before the request is where the stop arrives. A time in
    // the future makes the wait independent of how long the setup takes.
    *session.ai.request_paced_at.lock().await =
        Some(tokio::time::Instant::now() + std::time::Duration::from_secs(60));

    let stopped = send_with_notes(handle, &session, &contexts, &["NOTIZ-ALT"]);
    let stop = async {
        while session.ai.context.lock().await.history.is_empty() {
            tokio::task::yield_now().await;
        }
        session.request_auto_continue_stop();
    };
    let (stopped, ()) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Box::pin(async { tokio::join!(stopped, stop) }),
    )
    .await
    .expect("the stopped turn must end");
    assert!(stopped.is_empty(), "the first request must not go out");

    let sent = send_with_notes(handle, &session, &contexts, &["NOTIZ-NEU"]).await;

    assert_eq!(sent.len(), 1);
    assert!(!format!("{:?}", sent[0]).contains("NOTIZ-ALT"));
    assert!(sent[0].system_context.contains("NOTIZ-NEU"));
    assert!(!has_note_entry(&sent[0]));
}
