use sqlx::sqlite::SqliteConnectOptions;

use super::*;
use ssh_manager_core::profiles::ProfileStore;
use ssh_manager_core::ssh::CommandOutput;
use ssh_manager_core::testing::ServerBuilder;

use crate::SqliteProfileStore;

async fn in_memory_chat_session_store() -> (SqliteProfileStore, SqliteChatSessionStore) {
    let options = SqliteConnectOptions::new().filename(":memory:");
    let profile_store = SqliteProfileStore::connect_with(options)
        .await
        .expect("In-Memory-Store mit angewendeten Migrationen sollte immer aufbaubar sein");
    let chat_store = profile_store.chat_session_store();
    (profile_store, chat_store)
}

/// `chat_sessions.server_id` referenziert `servers(id)` — für die Tests
/// deshalb ein echter Server statt einer beliebigen UUID (sonst würde
/// die Fremdschlüssel-Einschränkung jeden `create_session()`-Aufruf
/// ablehnen), analog zu `prompt_history_store::tests::create_test_server`.
async fn create_test_server(profile_store: &SqliteProfileStore) -> ServerId {
    let server = ServerBuilder::new().name("Test-Server").build();
    let id = server.id;
    profile_store.create_server(&server).await.unwrap();
    id
}

fn text_message(role: Role, text: &str) -> ChatMessage {
    ChatMessage {
        role,
        content: MessageContent::Text(text.to_string()),
    }
}

#[tokio::test]
async fn test_messages_persist_in_correct_order() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    chat_store
        .append_message(session_id, &text_message(Role::User, "erstens"))
        .await
        .unwrap();
    chat_store
        .append_message(session_id, &text_message(Role::Assistant, "zweitens"))
        .await
        .unwrap();
    chat_store
        .append_message(session_id, &text_message(Role::User, "drittens"))
        .await
        .unwrap();

    let loaded = chat_store.load_session(session_id).await.unwrap();
    let texts: Vec<&str> = loaded
        .iter()
        .map(|m| match &m.content {
            MessageContent::Text(t) => t.as_str(),
            _ => panic!("erwartete Text-Nachricht"),
        })
        .collect();
    assert_eq!(texts, vec!["erstens", "zweitens", "drittens"]);
}

/// Spec 0034, Abschnitt 5, Punkt 1: "sich die gespeicherte Historie
/// laden lässt" — hier verifiziert als exakter Round-trip über alle
/// `MessageContent`-Varianten hinweg, nicht nur `Text`.
#[tokio::test]
async fn test_resume_loads_exact_persisted_history() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    let messages = vec![
        text_message(Role::User, "zeig mir die laufenden Prozesse"),
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::CommandResult {
                command: "ps aux".to_string(),
                output: CommandOutput {
                    stdout: b"PID TTY\n1 ?\n".to_vec(),
                    stderr: Vec::new(),
                    exit_code: Some(0),
                    truncated: false,
                },
                cancelled: false,
                waiting_for_input: false,
            },
        },
        ChatMessage {
            role: Role::ActionResult,
            content: MessageContent::ActionRejected {
                command: "rm -rf /".to_string(),
                reason: ssh_manager_core::ai::RejectionReason::User,
            },
        },
        // Issue #162, Migration 0020.
        ChatMessage {
            role: Role::Assistant,
            content: MessageContent::WebActivity(ssh_manager_core::ai::WebActivity {
                kind: ssh_manager_core::ai::WebActivityKind::Fetch,
                input: "https://example.com/doc".to_string(),
                results: vec![ssh_manager_core::ai::WebSource {
                    title: "Doc".to_string(),
                    url: "https://example.com/doc".to_string(),
                }],
                cited: Vec::new(),
                content: Some("Seitentext".to_string()),
                content_truncated: false,
                error_code: None,
            }),
        },
    ];
    for message in &messages {
        chat_store
            .append_message(session_id, message)
            .await
            .unwrap();
    }

    let loaded = chat_store.load_session(session_id).await.unwrap();
    assert_eq!(loaded, messages);
}

/// Issue #162: eine gespeicherte Web-Recherche aus einer Zeile ohne die
/// optionalen Felder bleibt lesbar (serde-Defaults).
#[test]
fn test_web_activity_deserializes_with_missing_optional_fields() {
    let json = r#"{"WebActivity":{"kind":"Search","input":"rust release"}}"#;
    let content: MessageContent = serde_json::from_str(json).unwrap();
    let MessageContent::WebActivity(activity) = content else {
        panic!("falsche Variante: {content:?}");
    };
    assert_eq!(activity.input, "rust release");
    assert!(activity.results.is_empty());
    assert_eq!(activity.content, None);
}

/// Issue #469: eine vor dieser Änderung gespeicherte Sitzung (nur die
/// alten JSON-Formen, keine Anhänge) lädt unverändert.
#[tokio::test]
async fn test_session_stored_before_attachments_loads_unchanged() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();
    for (i, (role, ctype, json)) in [
        ("user", "text", r#"{"Text":"old question"}"#),
        (
            "action_result",
            "action_rejected",
            r#"{"ActionRejected":{"command":"ls","reason":"User"}}"#,
        ),
    ]
    .iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO chat_messages (id, session_id, role, content_type, content, sequence, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(session_id.to_string())
        .bind(role)
        .bind(ctype)
        .bind(json)
        .bind(i as i64)
        .bind(Utc::now().to_rfc3339())
        .execute(&profile_store.pool)
        .await
        .unwrap();
    }
    let loaded = chat_store.load_session(session_id).await.unwrap();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded[0], text_message(Role::User, "old question"));
}

/// Spec 0034, Abschnitt 4, letzter Punkt: "`sequence` läuft weiter
/// hoch" beim Fortsetzen — kein Zurücksetzen, keine Lücke/Duplikat.
#[tokio::test]
async fn test_mark_resumed_then_appended_messages_continue_sequence() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    chat_store
        .append_message(session_id, &text_message(Role::User, "vor dem Trennen"))
        .await
        .unwrap();
    chat_store.mark_ended(session_id).await.unwrap();
    chat_store.mark_resumed(session_id).await.unwrap();
    chat_store
        .append_message(session_id, &text_message(Role::User, "nach dem Fortsetzen"))
        .await
        .unwrap();

    let loaded = chat_store.load_session(session_id).await.unwrap();
    assert_eq!(loaded.len(), 2);
    let texts: Vec<&str> = loaded
        .iter()
        .map(|m| match &m.content {
            MessageContent::Text(t) => t.as_str(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(texts, vec!["vor dem Trennen", "nach dem Fortsetzen"]);
}

async fn session_count(profile_store: &SqliteProfileStore, id: Uuid) -> i64 {
    sqlx::query("SELECT COUNT(*) AS n FROM chat_sessions WHERE id = ?")
        .bind(id.to_string())
        .fetch_one(&profile_store.pool)
        .await
        .unwrap()
        .get("n")
}

#[tokio::test]
async fn test_delete_if_empty_removes_empty_session() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let id = chat_store.create_session(&server_id, None).await.unwrap();
    assert!(chat_store.delete_if_empty(id).await.unwrap());
    assert_eq!(session_count(&profile_store, id).await, 0);
}

#[tokio::test]
async fn test_delete_if_empty_keeps_session_with_message() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let id = chat_store.create_session(&server_id, None).await.unwrap();
    // Message arrives before the delete (concurrent case).
    chat_store
        .append_message(id, &text_message(Role::User, "hi"))
        .await
        .unwrap();
    assert!(!chat_store.delete_if_empty(id).await.unwrap());
    chat_store.end_or_discard(id).await.unwrap();
    assert_eq!(session_count(&profile_store, id).await, 1);
    let ended: Option<String> = sqlx::query("SELECT ended_at FROM chat_sessions WHERE id = ?")
        .bind(id.to_string())
        .fetch_one(&profile_store.pool)
        .await
        .unwrap()
        .get("ended_at");
    assert!(ended.is_some());
}

#[tokio::test]
async fn test_mark_ended_sets_ended_at() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    chat_store.mark_ended(session_id).await.unwrap();

    let ended_at: Option<String> = sqlx::query("SELECT ended_at FROM chat_sessions WHERE id = ?")
        .bind(session_id.to_string())
        .fetch_one(&profile_store.pool)
        .await
        .unwrap()
        .get("ended_at");
    assert!(ended_at.is_some());
}

#[tokio::test]
async fn test_mark_resumed_resets_ended_at_to_null() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store.mark_ended(session_id).await.unwrap();

    chat_store.mark_resumed(session_id).await.unwrap();

    let ended_at: Option<String> = sqlx::query("SELECT ended_at FROM chat_sessions WHERE id = ?")
        .bind(session_id.to_string())
        .fetch_one(&profile_store.pool)
        .await
        .unwrap()
        .get("ended_at");
    assert!(ended_at.is_none());
}

/// Spec 0034, Abschnitt 3: "Der `content`-Wert entspricht exakt dem,
/// was tatsächlich durch den `OutputRedactor` gelaufen ist" — dieser
/// Test verifiziert nur, dass der Store selbst nichts zusätzlich
/// verändert (reiner Passthrough); die eigentliche Redaction ist
/// Aufgabe der Kernschleife (Teil 2), nicht dieses Stores.
#[tokio::test]
async fn test_store_persists_content_unmodified() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    let already_redacted = "API-Key: [REDIGIERT]";
    chat_store
        .append_message(session_id, &text_message(Role::User, already_redacted))
        .await
        .unwrap();

    let loaded = chat_store.load_session(session_id).await.unwrap();
    assert_eq!(
        loaded[0].content,
        MessageContent::Text(already_redacted.to_string())
    );
}

#[tokio::test]
async fn test_deleting_session_cascades_to_its_messages() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store
        .append_message(session_id, &text_message(Role::User, "wird verwaist"))
        .await
        .unwrap();

    sqlx::query("DELETE FROM chat_sessions WHERE id = ?")
        .bind(session_id.to_string())
        .execute(&profile_store.pool)
        .await
        .unwrap();

    let count: i64 = sqlx::query("SELECT COUNT(*) AS c FROM chat_messages WHERE session_id = ?")
        .bind(session_id.to_string())
        .fetch_one(&profile_store.pool)
        .await
        .unwrap()
        .get("c");
    assert_eq!(count, 0);
}

#[tokio::test]
async fn test_deleting_server_cascades_to_its_chat_sessions() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    profile_store.delete_server(&server_id).await.unwrap();

    let count: i64 = sqlx::query("SELECT COUNT(*) AS c FROM chat_sessions WHERE id = ?")
        .bind(session_id.to_string())
        .fetch_one(&profile_store.pool)
        .await
        .unwrap()
        .get("c");
    assert_eq!(count, 0);
}

#[tokio::test]
async fn test_list_sessions_for_server_orders_newest_first_with_message_counts() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let first = chat_store.create_session(&server_id, None).await.unwrap();
    // Reihenfolge über `started_at` erzwingen (sonst könnten beide
    // Sitzungen denselben Zeitstempel bekommen, wenn die Testmaschine
    // sehr schnell ist) — direktes SQL-Update statt `sleep`, um den
    // Test schnell und deterministisch zu halten.
    sqlx::query("UPDATE chat_sessions SET started_at = ? WHERE id = ?")
        .bind("2020-01-01T00:00:00Z")
        .bind(first.to_string())
        .execute(&profile_store.pool)
        .await
        .unwrap();
    chat_store
        .append_message(first, &text_message(Role::User, "eins"))
        .await
        .unwrap();

    let second = chat_store.create_session(&server_id, None).await.unwrap();
    sqlx::query("UPDATE chat_sessions SET started_at = ? WHERE id = ?")
        .bind("2020-06-01T00:00:00Z")
        .bind(second.to_string())
        .execute(&profile_store.pool)
        .await
        .unwrap();
    chat_store
        .append_message(second, &text_message(Role::User, "eins"))
        .await
        .unwrap();
    chat_store
        .append_message(second, &text_message(Role::Assistant, "zwei"))
        .await
        .unwrap();

    let listed = chat_store
        .list_sessions_for_server(&server_id)
        .await
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, second, "neueste zuerst");
    assert_eq!(listed[0].message_count, 2);
    assert_eq!(listed[1].id, first);
    assert_eq!(listed[1].message_count, 1);
}

#[tokio::test]
async fn test_rename_session_always_overwrites() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store
        .set_title_if_absent(session_id, "Automatischer Titel")
        .await
        .unwrap();

    chat_store
        .rename_session(session_id, "Manuell umbenannt")
        .await
        .unwrap();

    let listed = chat_store
        .list_sessions_for_server(&server_id)
        .await
        .unwrap();
    assert_eq!(listed[0].title.as_deref(), Some("Manuell umbenannt"));
}

/// Issue #551: backfill query — untitled sessions with a user message
/// only; titled and message-less sessions are not returned.
#[tokio::test]
async fn test_untitled_sessions_with_first_user_message() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let untitled = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store
        .append_message(untitled, &text_message(Role::Assistant, "hi"))
        .await
        .unwrap();
    chat_store
        .append_message(untitled, &text_message(Role::User, "erste"))
        .await
        .unwrap();
    chat_store
        .append_message(untitled, &text_message(Role::User, "zweite"))
        .await
        .unwrap();
    let titled = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store
        .append_message(titled, &text_message(Role::User, "x"))
        .await
        .unwrap();
    chat_store.set_title_if_absent(titled, "T").await.unwrap();
    let empty = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store
        .append_message(empty, &text_message(Role::Assistant, "nur ich"))
        .await
        .unwrap();

    let found = chat_store
        .untitled_sessions_with_first_user_message()
        .await
        .unwrap();
    assert_eq!(found, vec![(untitled, "erste".to_string())]);
    assert!(chat_store.has_title(titled).await.unwrap());
    assert!(!chat_store.has_title(empty).await.unwrap());
}

/// Spec 0034, Abschnitt 7: "Ein einmal automatisch gesetzter Titel wird
/// nicht ... erneut überschrieben."
#[tokio::test]
async fn test_set_title_if_absent_does_not_overwrite_existing_title() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    let first_set = chat_store
        .set_title_if_absent(session_id, "Erster Titel")
        .await
        .unwrap();
    let second_set = chat_store
        .set_title_if_absent(session_id, "Zweiter Titel")
        .await
        .unwrap();

    assert!(first_set);
    assert!(!second_set);
    let listed = chat_store
        .list_sessions_for_server(&server_id)
        .await
        .unwrap();
    assert_eq!(listed[0].title.as_deref(), Some("Erster Titel"));
}

#[tokio::test]
async fn test_delete_session_removes_it_from_listing() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    chat_store.delete_session(session_id).await.unwrap();

    assert!(chat_store
        .list_sessions_for_server(&server_id)
        .await
        .unwrap()
        .is_empty());
}

/// Spec 0034, Abschnitt 5: nur BEENDETE Sitzungen älter als der
/// Cutoff werden gelöscht — eine noch aktive (`ended_at IS NULL`)
/// Sitzung nie, unabhängig davon, wie alt `started_at` ist.
#[tokio::test]
async fn test_delete_ended_sessions_before_cutoff_spares_active_and_recent_sessions() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;

    let old_ended = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store.mark_ended(old_ended).await.unwrap();
    sqlx::query("UPDATE chat_sessions SET ended_at = ? WHERE id = ?")
        .bind("2020-01-01T00:00:00Z")
        .bind(old_ended.to_string())
        .execute(&profile_store.pool)
        .await
        .unwrap();

    let still_active = chat_store.create_session(&server_id, None).await.unwrap();
    sqlx::query("UPDATE chat_sessions SET started_at = ? WHERE id = ?")
        .bind("2020-01-01T00:00:00Z")
        .bind(still_active.to_string())
        .execute(&profile_store.pool)
        .await
        .unwrap();

    let recently_ended = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store.mark_ended(recently_ended).await.unwrap();

    let cutoff = chrono::DateTime::parse_from_rfc3339("2021-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let deleted_count = chat_store
        .delete_ended_sessions_before(cutoff)
        .await
        .unwrap();

    assert_eq!(deleted_count, 1);
    let remaining_ids: Vec<Uuid> = chat_store
        .list_sessions_for_server(&server_id)
        .await
        .unwrap()
        .into_iter()
        .map(|s| s.id)
        .collect();
    assert!(!remaining_ids.contains(&old_ended));
    assert!(remaining_ids.contains(&still_active));
    assert!(remaining_ids.contains(&recently_ended));
}

// --- Issue #504: extension parts and removal callbacks ------------------

const FNV_0021: u64 = 0xa4055fd604df3520;
const FNV_0022: u64 = 0xdb144d71f71e935d;

fn sample_extension_part() -> MessageContent {
    use ssh_manager_core::ai::{ExtensionMedia, ExtensionPart};
    MessageContent::Extension(ExtensionPart {
        extension: "files".to_string(),
        kind: "doc".to_string(),
        id: "ref-1".to_string(),
        label: "notes.txt".to_string(),
        media: ExtensionMedia::Text,
        estimated_tokens: 12,
    })
}

/// Issue #505: sealed content is never stored.
#[tokio::test]
async fn test_sealed_content_is_rejected_by_the_store() {
    use ssh_manager_core::ai::{
        DefaultOutputRedactor, ExtensionMedia, ExtensionPart, ExtensionSource, SealedContent,
    };
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();
    let part = ExtensionPart {
        extension: "files".into(),
        kind: "doc".into(),
        id: "r".into(),
        label: "a.txt".into(),
        media: ExtensionMedia::Text,
        estimated_tokens: 1,
    };
    let sealed = SealedContent::seal(
        &part,
        ExtensionSource::LocalFile,
        None,
        &DefaultOutputRedactor::new(),
    )
    .unwrap();
    let message = ChatMessage {
        role: Role::User,
        content: MessageContent::Sealed(sealed),
    };
    assert!(chat_store
        .append_message(session_id, &message)
        .await
        .is_err());
    assert!(chat_store
        .load_session(session_id)
        .await
        .unwrap()
        .is_empty());
    assert!(serde_json::to_string(&message.content).is_err());
}

/// An `extension` row survives migrate + reload, in order, next to the
/// message text.
#[tokio::test]
async fn test_extension_part_round_trips_through_store() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();
    let messages = vec![
        text_message(Role::User, "look at this"),
        ChatMessage {
            role: Role::User,
            content: sample_extension_part(),
        },
    ];
    for m in &messages {
        chat_store.append_message(session_id, m).await.unwrap();
    }
    assert_eq!(chat_store.load_session(session_id).await.unwrap(), messages);
    let ctype: String =
        sqlx::query_scalar("SELECT content_type FROM chat_messages WHERE content_type != 'text'")
            .fetch_one(&profile_store.pool)
            .await
            .unwrap();
    assert_eq!(ctype, "extension");
}

/// Issue #545: a question round-trips through the store (same id, options
/// and flag) and is stored with its own `content_type`; a database from
/// before migration 0024 keeps its rows and accepts the new type.
#[tokio::test]
async fn test_question_round_trips_and_migration_0024_keeps_old_rows() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();
    let question = ChatMessage {
        role: Role::Assistant,
        content: MessageContent::Question {
            question_id: Uuid::new_v4(),
            question: "Which fix?".to_string(),
            options: vec![
                ssh_manager_core::profiles::AskUserOption {
                    label: "A".to_string(),
                    description: Some("first".to_string()),
                },
                ssh_manager_core::profiles::AskUserOption {
                    label: "B".to_string(),
                    description: None,
                },
            ],
            multi_select: true,
        },
    };
    chat_store
        .append_message(session_id, &question)
        .await
        .unwrap();
    assert_eq!(
        chat_store.load_session(session_id).await.unwrap(),
        vec![question.clone()]
    );
    let ctype: String = sqlx::query_scalar("SELECT content_type FROM chat_messages")
        .fetch_one(&profile_store.pool)
        .await
        .unwrap();
    assert_eq!(ctype, "question");

    // Old database (up to 0022) migrates through 0024 and keeps its rows.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dev.db");
    let old_session = Uuid::new_v4();
    database_at_0022(&path, old_session).await;
    let store = SqliteProfileStore::connect_plaintext(&path).await.unwrap();
    let chat = store.chat_session_store();
    assert_eq!(chat.load_session(old_session).await.unwrap().len(), 2);
    chat.append_message(old_session, &question).await.unwrap();
    assert_eq!(chat.load_session(old_session).await.unwrap().len(), 3);
}

/// Setup for the 0023 tests: a file database migrated only up to 0022
/// (the state of a development database that applied 0021/0022), holding
/// a text row, an `attachments` row and an `extension` row.
async fn database_at_0022(path: &std::path::Path, session_id: Uuid) {
    use sqlx::migrate::Migrator;
    use sqlx::ConnectOptions as _;
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(false);
    let mut conn = options.connect().await.unwrap();
    let old = Migrator {
        migrations: std::borrow::Cow::Owned(
            sqlx::migrate!()
                .iter()
                .filter(|m| m.version <= 22)
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    };
    old.run(&mut conn).await.unwrap();
    let server_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO servers (id, name, host, port, username, auth_method, notes, \
         post_ingest_policy, ai_injection_check_enabled, created_at, updated_at) \
         VALUES (?, 'n', 'h', 22, 'u', '\"Agent\"', '', 'Strict', 1, '2026-01-01', '2026-01-01')",
    )
    .bind(&server_id)
    .execute(&mut conn)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_sessions (id, server_id, started_at) VALUES (?, ?, '2026-01-01')",
    )
    .bind(session_id.to_string())
    .bind(&server_id)
    .execute(&mut conn)
    .await
    .unwrap();
    let ext = serde_json::to_string(&sample_extension_part()).unwrap();
    let rows = [
        ("user", "text", r#"{"Text":"old question"}"#.to_string()),
        ("user", "attachments", r#"{"Attachments":[]}"#.to_string()),
        ("user", "extension", ext),
    ];
    for (i, (role, ctype, json)) in rows.iter().enumerate() {
        sqlx::query(
            "INSERT INTO chat_messages (id, session_id, role, content_type, content, sequence, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(Uuid::new_v4().to_string())
        .bind(session_id.to_string())
        .bind(role)
        .bind(ctype)
        .bind(json)
        .bind(i as i64)
        .bind(Utc::now().to_rfc3339())
        .execute(&mut conn)
        .await
        .unwrap();
    }
}

/// A database that applied 0021 and holds an `attachments` row migrates
/// through 0023 and opens; the row is gone, the other messages load, and
/// the constraint no longer allows the type.
#[tokio::test]
async fn test_migration_0023_deletes_attachments_rows_and_keeps_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dev.db");
    let session_id = Uuid::new_v4();
    database_at_0022(&path, session_id).await;

    let store = SqliteProfileStore::connect_plaintext(&path).await.unwrap();
    let chat_store = store.chat_session_store();
    let loaded = chat_store.load_session(session_id).await.unwrap();
    assert_eq!(
        loaded,
        vec![
            text_message(Role::User, "old question"),
            ChatMessage {
                role: Role::User,
                content: sample_extension_part(),
            },
        ]
    );
    let attachments: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM chat_messages WHERE content_type = 'attachments'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(attachments, 0);
    let insert = sqlx::query(
        "INSERT INTO chat_messages (id, session_id, role, content_type, content, sequence, created_at) \
         VALUES (?, ?, 'user', 'attachments', '{}', 9, '2026-01-01')",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(session_id.to_string())
    .execute(&store.pool)
    .await;
    assert!(insert.is_err(), "constraint must reject 'attachments'");
}

/// Migrations 0021 and 0022 must stay byte-identical (sqlx checks
/// checksums of applied migrations); 0023 is the one that drops
/// `attachments`. A fresh database runs every migration up to the latest.
#[test]
fn test_migrations_0021_0022_are_unchanged_and_0023_drops_attachments() {
    fn fnv1a(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf29ce484222325, |h, b| {
            (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
        })
    }
    // Windows checkouts may convert line endings; the hash is over LF.
    fn lf(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().copied().filter(|b| *b != b'\r').collect()
    }
    let m0021 = include_bytes!("../../migrations/0021_chat_messages_attachments.sql");
    assert_eq!(
        fnv1a(&lf(m0021)),
        FNV_0021,
        "migration 0021 must not change"
    );
    let m0022 = include_bytes!("../../migrations/0022_chat_messages_extension.sql");
    assert_eq!(
        fnv1a(&lf(m0022)),
        FNV_0022,
        "migration 0022 must not change"
    );
    let m0023 = include_str!("../../migrations/0023_chat_messages_drop_attachments.sql");
    assert!(m0023.contains("'extension'") && !m0023.contains("'attachments',"));
    let versions: Vec<i64> = sqlx::migrate!().iter().map(|m| m.version).collect();
    assert_eq!(versions, (1..=38).collect::<Vec<i64>>());
}

/// Observer recording the removed ids.
#[derive(Default)]
struct Recording(std::sync::Mutex<Vec<Vec<Uuid>>>);
#[async_trait::async_trait]
impl ChatSessionRemovalObserver for Recording {
    async fn sessions_removed(&self, ids: &[Uuid]) {
        self.0.lock().unwrap().push(ids.to_vec());
    }
}

async fn observed_store() -> (
    SqliteProfileStore,
    SqliteChatSessionStore,
    std::sync::Arc<Recording>,
) {
    let (profile_store, _) = in_memory_chat_session_store().await;
    let rec = std::sync::Arc::new(Recording::default());
    profile_store.set_chat_removal_observer(rec.clone());
    let chat_store = profile_store.chat_session_store();
    (profile_store, chat_store, rec)
}

fn flat(rec: &Recording) -> Vec<Uuid> {
    rec.0.lock().unwrap().iter().flatten().copied().collect()
}

#[tokio::test]
async fn test_single_delete_reports_the_session_once_after_success() {
    let (profile_store, chat_store, rec) = observed_store().await;
    let server_id = create_test_server(&profile_store).await;
    let id = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store.delete_session(id).await.unwrap();
    assert_eq!(flat(&rec), vec![id]);
    // Deleting again removes nothing and reports nothing.
    chat_store.delete_session(id).await.unwrap();
    assert_eq!(flat(&rec), vec![id]);
}

#[tokio::test]
async fn test_retention_delete_reports_exactly_the_removed_sessions() {
    let (profile_store, chat_store, rec) = observed_store().await;
    let server_id = create_test_server(&profile_store).await;
    let old = chat_store.create_session(&server_id, None).await.unwrap();
    let active = chat_store.create_session(&server_id, None).await.unwrap();
    sqlx::query("UPDATE chat_sessions SET ended_at = ? WHERE id = ?")
        .bind("2020-01-01T00:00:00Z")
        .bind(old.to_string())
        .execute(&profile_store.pool)
        .await
        .unwrap();
    let cutoff = chrono::DateTime::parse_from_rfc3339("2021-01-01T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(
        chat_store
            .delete_ended_sessions_before(cutoff)
            .await
            .unwrap(),
        1
    );
    assert_eq!(flat(&rec), vec![old]);
    assert!(!flat(&rec).contains(&active));
}

#[tokio::test]
async fn test_server_delete_reports_all_cascaded_sessions_only_after_success() {
    let (profile_store, chat_store, rec) = observed_store().await;
    let server_id = create_test_server(&profile_store).await;
    let other = create_test_server(&profile_store).await;
    let a = chat_store.create_session(&server_id, None).await.unwrap();
    let b = chat_store.create_session(&server_id, None).await.unwrap();
    let _kept = chat_store.create_session(&other, None).await.unwrap();

    // A failing delete (unknown server) reports nothing.
    let missing = ServerId(Uuid::new_v4());
    assert!(profile_store.delete_server(&missing).await.is_err());
    assert!(flat(&rec).is_empty());

    profile_store.delete_server(&server_id).await.unwrap();
    let mut reported = flat(&rec);
    reported.sort();
    let mut expected = vec![a, b];
    expected.sort();
    assert_eq!(reported, expected);
}

#[tokio::test]
async fn test_chat_session_ids_lists_exactly_the_existing_sessions() {
    let (profile_store, chat_store, _rec) = observed_store().await;
    let server_id = create_test_server(&profile_store).await;
    let a = chat_store.create_session(&server_id, None).await.unwrap();
    let b = chat_store.create_session(&server_id, None).await.unwrap();
    chat_store.delete_session(a).await.unwrap();
    assert_eq!(profile_store.chat_session_ids().await.unwrap(), vec![b]);
}

// --- Issue #113: Klartext in der verschlüsselten Datei -----------------

/// Liest Speicherklasse und Wert einer Spalte roh, am Store vorbei.
async fn raw_text_column(
    profile_store: &SqliteProfileStore,
    sql: &str,
    id: Uuid,
) -> (String, String) {
    sqlx::query_as(sqlx::AssertSqlSafe(sql.to_string()))
        .bind(id.to_string())
        .fetch_one(&profile_store.pool)
        .await
        .unwrap()
}

/// Issue #113: Eine neue Nachricht liegt als SQLite-`TEXT` mit genau dem
/// JSON des `MessageContent` in `chat_messages.content` — keine
/// feldweise Verschlüsselung mehr dazwischen. (Gegenprobe: Mit dem
/// früheren Store stand hier ein `BLOB` aus Nonce und Chiffrat, und der
/// Test schlug fehl.)
#[tokio::test]
async fn test_issue_113_a_new_message_is_stored_as_plaintext_text() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();
    let message = text_message(Role::User, "Diagnose auf server42.internal");

    chat_store
        .append_message(session_id, &message)
        .await
        .unwrap();

    let (storage_class, raw) = raw_text_column(
        &profile_store,
        "SELECT typeof(content), CAST(content AS TEXT) FROM chat_messages WHERE session_id = ?",
        session_id,
    )
    .await;
    assert_eq!(storage_class, "text");
    assert_eq!(raw, serde_json::to_string(&message.content).unwrap());
}

/// Issue #113: dasselbe für `chat_sessions.summary_text`.
#[tokio::test]
async fn test_issue_113_a_new_summary_is_stored_as_plaintext_text() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    chat_store
        .save_summary(session_id, "Zusammenfassung: nginx neu gestartet", 3)
        .await
        .unwrap();

    let (storage_class, raw) = raw_text_column(
        &profile_store,
        "SELECT typeof(summary_text), CAST(summary_text AS TEXT) FROM chat_sessions \
         WHERE id = ?",
        session_id,
    )
    .await;
    assert_eq!(storage_class, "text");
    assert_eq!(raw, "Zusammenfassung: nginx neu gestartet");
    assert_eq!(
        chat_store.load_summary(session_id).await.unwrap(),
        Some(("Zusammenfassung: nginx neu gestartet".to_string(), 3))
    );
}

/// `load_summary` muss für eine Sitzung ohne je gespeicherte
/// Zusammenfassung `Ok(None)` liefern (additive Migration: beide
/// Spalten `NULL`), nicht fälschlich einen Fehler.
#[tokio::test]
async fn test_load_summary_returns_none_when_never_saved() {
    let (profile_store, chat_store) = in_memory_chat_session_store().await;
    let server_id = create_test_server(&profile_store).await;
    let session_id = chat_store.create_session(&server_id, None).await.unwrap();

    let loaded = chat_store.load_summary(session_id).await.unwrap();
    assert_eq!(loaded, None);
}
