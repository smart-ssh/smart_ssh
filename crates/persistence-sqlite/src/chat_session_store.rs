//! SQLite-gestützte Persistenz für Chat-Sitzungen/-Nachrichten (Spec 0034,
//! Abschnitt 2/4).
//!
//! **Eigener Store statt Erweiterung von [`crate::SqliteProfileStore`]**,
//! aus demselben Grund wie [`crate::SqlitePromptHistoryStore`]/
//! [`crate::SqlitePolicyStore`] (s. dortige Modul-Kommentare): fachlich
//! unabhängig von Server-/Gruppen-Profilen, teilt sich aber denselben
//! `SqlitePool` (s. [`SqliteChatSessionStore::new`] und
//! `crate::store::SqliteProfileStore::chat_session_store`).
//!
//! Der Store deckt Sitzung anlegen, Nachricht anhängen, Sitzung laden,
//! als beendet/fortgesetzt markieren, Zusammenfassung, Titel sowie
//! Auflisten, Umbenennen, Löschen und die Aufbewahrung ab. Gelöschte Sitzungen
//! meldet er an einen [`ChatSessionRemovalObserver`].
//!
//! **Klartext in der verschlüsselten Datei** (Issue #113, ADR 0112):
//! `content` (JSON eines `MessageContent`) und `summary_text` werden als
//! SQLite-`TEXT` geschrieben, auch wenn die Spalten seit Migration
//! `0009`/`0012` als `BLOB` deklariert sind. Die frühere feldweise
//! Verschlüsselung (Spec 0036) ist zurückgebaut; geschützt ist der Inhalt
//! durch die Verschlüsselung der ganzen Datei (Spec 0101). Altzeilen stellt
//! `crate::field_content_decryption` beim Start einmal um.

use chrono::Utc;
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use ssh_manager_core::ai::{ChatMessage, MessageContent, Role};
use ssh_manager_core::shared::ServerId;
use uuid::Uuid;

mod file_backups;
mod provider_activity;

pub use file_backups::ChatFileBackup;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatSessionStoreError {
    Backend(String),
    /// SQLite failure with its kind (issue #885).
    Database(crate::error_kind::DbFailure),
    /// Die geladene `content`-Spalte einer Nachricht ließ sich nicht als
    /// `MessageContent` deserialisieren — z. B. korrupte/fremde Daten.
    /// Eigene Variante statt in `Backend` verpackt, damit Aufrufer diesen
    /// Fall (Integritätsproblem, nicht bloß ein DB-Zugriffsfehler) gezielt
    /// von einem reinen Verbindungsfehler unterscheiden können (Spec 0034,
    /// Abschnitt 5, Punkt 1: "Integritätsprüfung, keine korrupten Daten").
    CorruptContent {
        message_id: String,
        reason: String,
    },
}

impl std::fmt::Display for ChatSessionStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChatSessionStoreError::Database(d) => write!(f, "Datenbankfehler: {}", d.message),
            ChatSessionStoreError::Backend(msg) => write!(f, "Datenbankfehler: {msg}"),
            ChatSessionStoreError::CorruptContent { message_id, reason } => write!(
                f,
                "Nachricht '{message_id}' konnte nicht gelesen werden: {reason}"
            ),
        }
    }
}

impl std::error::Error for ChatSessionStoreError {}

fn role_to_text(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::ActionResult => "action_result",
    }
}

/// Fail-safe auf `ActionResult` bei einem unbekannten Wert — dieselbe
/// Fail-safe-Haltung wie `mapping::post_ingest_policy_from_text`. In der
/// Praxis unerreichbar, solange die `CHECK`-Constraint aus der Migration
/// greift; nur als letzte Verteidigungslinie gegen eine künftig erweiterte
/// Spalte, die dieser Code-Stand noch nicht kennt.
fn role_from_text(raw: &str) -> Role {
    match raw {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        _ => Role::ActionResult,
    }
}

fn content_type_for(content: &MessageContent) -> &'static str {
    match content {
        MessageContent::Text(_) => "text",
        MessageContent::CommandResult { .. } => "command_result",
        MessageContent::ActionRejected { .. } => "action_rejected",
        // Issue #162, Migration `0020_...sql`.
        MessageContent::WebActivity(_) => "web_activity",
        // Issue #504, Migration `0022_...sql`.
        MessageContent::Extension(_) => "extension",
        // Issue #505: sealed content exists only in a send copy and is
        // rejected before this point (`append_message`).
        MessageContent::Sealed(_) => "sealed",
        // Issue #545, Migration `0024_...sql`.
        MessageContent::Question { .. } => "question",
        MessageContent::ProviderActivity(_) => "provider_activity",
        // Issue #2247, Migration `0037_...sql`.
        MessageContent::ActionError(_) => "action_error",
    }
}

/// Issue #504 (ADR 0141): told after chat sessions were removed — single
/// delete, retention delete and (via the profile store) server delete. Called
/// only after the delete succeeded; a crash in between is covered by the
/// extension's `reconcile` at the next start.
#[async_trait::async_trait]
pub trait ChatSessionRemovalObserver: Send + Sync {
    async fn sessions_removed(&self, session_ids: &[Uuid]);
}

/// Slot shared between the profile store and every chat store made from it,
/// so the observer set once at startup reaches all delete paths.
pub(crate) type RemovalHook =
    std::sync::Arc<std::sync::OnceLock<std::sync::Arc<dyn ChatSessionRemovalObserver>>>;

pub(crate) async fn notify_removed(hook: &RemovalHook, ids: &[Uuid]) {
    if ids.is_empty() {
        return;
    }
    if let Some(observer) = hook.get() {
        observer.sessions_removed(ids).await;
    }
}

/// S. Moduldoc — teilt sich den Pool mit [`crate::SqliteProfileStore`].
#[derive(Clone)]
pub struct SqliteChatSessionStore {
    pool: SqlitePool,
    removal: RemovalHook,
}

impl SqliteChatSessionStore {
    pub fn new(pool: SqlitePool) -> Self {
        Self {
            pool,
            removal: RemovalHook::default(),
        }
    }

    /// Closes the shared pool so every later call fails: lets a test of a
    /// caller prove it survives a failing store.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn close_for_tests(&self) {
        self.pool.close().await;
    }

    pub(crate) fn with_removal_hook(pool: SqlitePool, removal: RemovalHook) -> Self {
        Self { pool, removal }
    }

    /// Spec 0034, Abschnitt 4: "Eine Sitzung beginnt bei `connect()`" —
    /// `started_at` wird hier gesetzt, `ended_at` bleibt `NULL` (aktiv),
    /// `title` bleibt `NULL` (Abschnitt 7: bis automatisch generiert).
    pub async fn create_session(
        &self,
        server_id: &ServerId,
        ai_provider_id: Option<Uuid>,
    ) -> Result<Uuid, ChatSessionStoreError> {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO chat_sessions \
             (id, server_id, title, started_at, ended_at, ai_provider_id) \
             VALUES (?, ?, NULL, ?, NULL, ?)",
        )
        .bind(id.to_string())
        .bind(server_id.0.to_string())
        .bind(Utc::now().to_rfc3339())
        .bind(ai_provider_id.map(|id| id.to_string()))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Spec 0034, Abschnitt 4: "Jede Nachricht ... wird fortlaufend
    /// geschrieben, sobald sie entsteht — kein Sammeln bis zum
    /// Verbindungsende." `sequence` wird hier serverseitig als
    /// "ein höher als die bisher höchste Sequenznummer dieser Sitzung"
    /// bestimmt (0, falls die Sitzung noch keine Nachricht hat) — der
    /// Aufrufer muss selbst keine fortlaufende Zählung pflegen.
    ///
    /// `content` wird als JSON serialisiert (s. Moduldoc auf
    /// `MessageContent`s `Serialize`-Ableitung) und als Text gespeichert
    /// (s. Moduldoc) — bereits redigierter Inhalt wird hier vorausgesetzt,
    /// nicht selbst geprüft (Spec 0034, Abschnitt 3: das ist Aufgabe des
    /// Aufrufers/`OutputRedactor`, bevor diese Funktion überhaupt aufgerufen
    /// wird). `MessageContent::Sealed` wird mit `Backend` abgelehnt und nie
    /// gespeichert.
    pub async fn append_message(
        &self,
        session_id: Uuid,
        message: &ChatMessage,
    ) -> Result<Uuid, ChatSessionStoreError> {
        // Issue #505: sealed extension content is never stored, only the
        // opaque `Extension` reference is.
        if matches!(message.content, MessageContent::Sealed(_)) {
            return Err(ChatSessionStoreError::Backend(
                "sealed extension content cannot be persisted".to_string(),
            ));
        }
        let session_id_str = session_id.to_string();

        // Issue #903: read-max and insert in one transaction. `BEGIN
        // IMMEDIATE` takes the write lock up front, so no other writer can
        // slip between the SELECT and the INSERT (and the UNIQUE index from
        // migration 0027 backs it up).
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let next_sequence: i64 = sqlx::query(
            "SELECT COALESCE(MAX(sequence), -1) + 1 AS next FROM chat_messages WHERE session_id = ?",
        )
        .bind(&session_id_str)
        .fetch_one(&mut *tx)
        .await
        ?
        .get("next");

        let content_json = serde_json::to_string(&message.content).map_err(|e| {
            ChatSessionStoreError::Backend(format!(
                "MessageContent-Serialisierung fehlgeschlagen: {e}"
            ))
        })?;
        let message_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO chat_messages \
             (id, session_id, role, content_type, content, sequence, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(message_id.to_string())
        .bind(&session_id_str)
        .bind(role_to_text(message.role))
        .bind(content_type_for(&message.content))
        .bind(&content_json)
        .bind(next_sequence)
        .bind(Utc::now().to_rfc3339())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        Ok(message_id)
    }

    /// Spec 0034, Abschnitt 8 (`resume_chat_session`): "lädt ... die
    /// gespeicherte Historie" — alle Nachrichten einer Sitzung, sortiert
    /// nach `sequence` (Migrations-Index `idx_chat_messages_session` deckt
    /// genau diese Sortierung ab). Ein Inhalt, der kein Text ist (eine nicht
    /// umgestellte Altzeile), ist ein sichtbarer Fehler.
    pub async fn load_session(
        &self,
        session_id: Uuid,
    ) -> Result<Vec<ChatMessage>, ChatSessionStoreError> {
        let rows = sqlx::query(
            "SELECT id, role, content FROM chat_messages \
             WHERE session_id = ? ORDER BY sequence ASC",
        )
        .bind(session_id.to_string())
        .fetch_all(&self.pool)
        .await?;

        rows.into_iter()
            .map(|row| {
                let id: String = row.get("id");
                let role_raw: String = row.get("role");
                let content_raw: String = row.try_get("content")?;
                let content: MessageContent = serde_json::from_str(&content_raw).map_err(|e| {
                    ChatSessionStoreError::CorruptContent {
                        message_id: id.clone(),
                        reason: e.to_string(),
                    }
                })?;
                Ok(ChatMessage {
                    role: role_from_text(&role_raw),
                    content,
                })
            })
            .collect()
    }

    /// Whether a `chat_sessions` row with this id exists.
    pub async fn session_exists(&self, session_id: Uuid) -> Result<bool, ChatSessionStoreError> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chat_sessions WHERE id = ?")
            .bind(session_id.to_string())
            .fetch_one(&self.pool)
            .await?;
        Ok(count > 0)
    }

    /// Whether the chat `session_id` exists and belongs to `server_id`
    /// (issue #1953: per-chat data is only used through a session of the
    /// server its chat was held on).
    pub async fn session_belongs_to_server(
        &self,
        session_id: Uuid,
        server_id: &ServerId,
    ) -> Result<bool, ChatSessionStoreError> {
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM chat_sessions WHERE id = ? AND server_id = ?")
                .bind(session_id.to_string())
                .bind(server_id.0.to_string())
                .fetch_one(&self.pool)
                .await?;
        Ok(count > 0)
    }

    /// Spec 0034, Abschnitt 4: "endet bei `disconnect()`".
    pub async fn mark_ended(&self, session_id: Uuid) -> Result<(), ChatSessionStoreError> {
        sqlx::query("UPDATE chat_sessions SET ended_at = ? WHERE id = ?")
            .bind(Utc::now().to_rfc3339())
            .bind(session_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Issue #543 / Spec 0034, Abschnitt 4: deletes the session iff it has
    /// no `chat_messages`. Check and delete are one statement, so a message arriving concurrently either lands first (row
    /// kept) or hits a missing session. Returns whether a row was deleted.
    pub async fn delete_if_empty(&self, session_id: Uuid) -> Result<bool, ChatSessionStoreError> {
        let res = sqlx::query(
            "DELETE FROM chat_sessions WHERE id = ? \
             AND NOT EXISTS (SELECT 1 FROM chat_messages WHERE session_id = chat_sessions.id)",
        )
        .bind(session_id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Ends a session: an empty one is discarded, any other is marked ended.
    pub async fn end_or_discard(&self, session_id: Uuid) -> Result<(), ChatSessionStoreError> {
        if self.delete_if_empty(session_id).await? {
            return Ok(());
        }
        self.mark_ended(session_id).await
    }

    /// Spec 0034, Abschnitt 4: "Beim Fortsetzen ... wird dieselbe
    /// `chat_sessions`-Zeile weiterverwendet (`ended_at` wird auf `NULL`
    /// zurückgesetzt, `sequence` läuft weiter hoch)" — Letzteres ergibt
    /// sich automatisch aus [`Self::append_message`]s
    /// `MAX(sequence) + 1`-Logik, ohne einen eigenen Zähler
    /// zurücksetzen/fortführen zu müssen.
    pub async fn mark_resumed(&self, session_id: Uuid) -> Result<(), ChatSessionStoreError> {
        sqlx::query("UPDATE chat_sessions SET ended_at = NULL WHERE id = ?")
            .bind(session_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Spec 0057, §2.3: speichert die aktuelle rollierende Zusammenfassung
    /// (`app_logic::compaction::RollingSummary`, hier bewusst nur als
    /// primitives `(&str, i64)`-Paar entgegengenommen statt des
    /// app-logic-eigenen Typs — `persistence-sqlite` hängt nicht von
    /// `app-logic` ab). `text` wird wie `content` als Text gespeichert
    /// (s. Moduldoc). Ein `UPDATE` auf dieselbe `chat_sessions`-Zeile statt
    /// einer separaten Tabelle — es gibt immer höchstens EINE aktuelle Summary
    /// pro Sitzung, kein append-only-Bedarf wie beim Ledger (Spec 0057,
    /// §1).
    pub async fn save_summary(
        &self,
        session_id: Uuid,
        text: &str,
        rounds_covered: i64,
    ) -> Result<(), ChatSessionStoreError> {
        sqlx::query(
            "UPDATE chat_sessions SET summary_text = ?, summary_rounds_covered = ? WHERE id = ?",
        )
        .bind(text)
        .bind(rounds_covered)
        .bind(session_id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Gegenstück zu [`Self::save_summary`] — `Ok(None)`, wenn die Sitzung
    /// noch nie kompaktiert werden musste oder nicht existiert (beide
    /// Spalten `NULL`, der Migrations-Default).
    pub async fn load_summary(
        &self,
        session_id: Uuid,
    ) -> Result<Option<(String, i64)>, ChatSessionStoreError> {
        let row = sqlx::query(
            "SELECT summary_text, summary_rounds_covered FROM chat_sessions WHERE id = ?",
        )
        .bind(session_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let text: Option<String> = row.try_get("summary_text")?;
        let rounds_covered: Option<i64> = row.get("summary_rounds_covered");
        let (Some(text), Some(rounds_covered)) = (text, rounds_covered) else {
            return Ok(None);
        };
        Ok(Some((text, rounds_covered)))
    }

    /// Spec 0034, Abschnitt 8: `list_chat_sessions(server_id)`. Neueste
    /// zuerst (Abschnitt 6: "Liste vergangener Sitzungen darunter, neueste
    /// zuerst"), inklusive Nachrichtenanzahl (per Korrelations-Subquery,
    /// kein zweiter Roundtrip pro Sitzung).
    pub async fn list_sessions_for_server(
        &self,
        server_id: &ServerId,
    ) -> Result<Vec<ChatSessionSummary>, ChatSessionStoreError> {
        let rows = sqlx::query(
            "SELECT id, title, started_at, ended_at, \
                    (SELECT COUNT(*) FROM chat_messages WHERE session_id = chat_sessions.id) AS message_count \
             FROM chat_sessions WHERE server_id = ? ORDER BY started_at DESC",
        )
        .bind(server_id.0.to_string())
        .fetch_all(&self.pool)
        .await
        ?;

        rows.into_iter()
            .map(|row| {
                let id_raw: String = row.get("id");
                let id = Uuid::parse_str(&id_raw).map_err(|e| {
                    ChatSessionStoreError::Backend(format!("ungültige UUID in Spalte id: {e}"))
                })?;
                let started_at_raw: String = row.get("started_at");
                let started_at = parse_timestamp(&started_at_raw)?;
                let ended_at = row
                    .get::<Option<String>, _>("ended_at")
                    .map(|raw| parse_timestamp(&raw))
                    .transpose()?;
                Ok(ChatSessionSummary {
                    id,
                    title: row.get("title"),
                    started_at,
                    ended_at,
                    message_count: row.get("message_count"),
                })
            })
            .collect()
    }

    /// Spec 0034, Abschnitt 8: `rename_chat_session(session_id, new_title)`
    /// — "überschreibt den automatischen Titel dauerhaft", also
    /// unbedingt, anders als [`Self::set_title_if_absent`].
    pub async fn rename_session(
        &self,
        session_id: Uuid,
        new_title: &str,
    ) -> Result<(), ChatSessionStoreError> {
        sqlx::query("UPDATE chat_sessions SET title = ? WHERE id = ?")
            .bind(new_title)
            .bind(session_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Spec 0034, Abschnitt 7: automatische Titel-Generierung — "Ein einmal
    /// automatisch gesetzter Titel wird nicht ... erneut überschrieben".
    /// Das `WHERE title IS NULL` macht das atomar in der DB statt als
    /// Read-then-write im Aufrufer (sonst ein theoretisches Race, falls je
    /// zwei gleichzeitige Trigger für dieselbe Sitzung liefen). Gibt
    /// zurück, ob tatsächlich gesetzt wurde (`false`, wenn bereits ein
    /// Titel bestand) — nicht, dass ein Aufrufer das aktuell auswertet,
    /// aber ehrlicher als stillschweigend zu verschlucken, ob der
    /// Aufruf etwas bewirkt hat.
    pub async fn set_title_if_absent(
        &self,
        session_id: Uuid,
        title: &str,
    ) -> Result<bool, ChatSessionStoreError> {
        let result =
            sqlx::query("UPDATE chat_sessions SET title = ? WHERE id = ? AND title IS NULL")
                .bind(title)
                .bind(session_id.to_string())
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Issue #551: whether the session already has a title (automatic or
    /// manual). A missing row counts as "no title".
    pub async fn has_title(&self, session_id: Uuid) -> Result<bool, ChatSessionStoreError> {
        let row = sqlx::query("SELECT title FROM chat_sessions WHERE id = ?")
            .bind(session_id.to_string())
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.is_some_and(|r| r.get::<Option<String>, _>("title").is_some()))
    }

    /// Issue #551: text of the first stored user message of a session
    /// (`None` if there is none). Only plain text messages count.
    pub async fn first_user_message_text(
        &self,
        session_id: Uuid,
    ) -> Result<Option<String>, ChatSessionStoreError> {
        let row = sqlx::query(
            "SELECT content FROM chat_messages \
             WHERE session_id = ? AND role = 'user' AND content_type = 'text' \
             ORDER BY sequence ASC LIMIT 1",
        )
        .bind(session_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let raw: String = row.try_get("content")?;
        match serde_json::from_str::<MessageContent>(&raw) {
            Ok(MessageContent::Text(text)) => Ok(Some(text)),
            Ok(_) => Ok(None),
            Err(e) => Err(ChatSessionStoreError::Backend(format!(
                "ungültiger Nachrichteninhalt: {e}"
            ))),
        }
    }

    /// Issue #551 (backfill): every untitled session together with the text
    /// of its first stored user message. Sessions without a user text
    /// message are not returned.
    pub async fn untitled_sessions_with_first_user_message(
        &self,
    ) -> Result<Vec<(Uuid, String)>, ChatSessionStoreError> {
        let rows = sqlx::query(
            "SELECT id FROM chat_sessions s WHERE title IS NULL AND EXISTS \
             (SELECT 1 FROM chat_messages m WHERE m.session_id = s.id \
              AND m.role = 'user' AND m.content_type = 'text')",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::new();
        for row in rows {
            let id_raw: String = row.get("id");
            let id = Uuid::parse_str(&id_raw).map_err(|e| {
                ChatSessionStoreError::Backend(format!("ungültige UUID in Spalte id: {e}"))
            })?;
            if let Some(text) = self.first_user_message_text(id).await? {
                out.push((id, text));
            }
        }
        Ok(out)
    }

    /// Spec 0034, Abschnitt 8: `delete_chat_session(session_id)` —
    /// zugehörige Nachrichten verschwinden automatisch über
    /// `ON DELETE CASCADE` (Migration).
    pub async fn delete_session(&self, session_id: Uuid) -> Result<(), ChatSessionStoreError> {
        let result = sqlx::query("DELETE FROM chat_sessions WHERE id = ?")
            .bind(session_id.to_string())
            .execute(&self.pool)
            .await?;
        // Issue #504: only after a successful delete, once per removed session.
        if result.rows_affected() > 0 {
            notify_removed(&self.removal, &[session_id]).await;
        }
        Ok(())
    }

    /// Spec 0034, Abschnitt 5: Aufbewahrungs-Job — löscht beendete
    /// Sitzungen, deren `ended_at` vor `cutoff` liegt. Noch aktive
    /// Sitzungen (`ended_at IS NULL`) werden nie gelöscht, unabhängig vom
    /// Cutoff — eine laufende Sitzung hat kein "Alter" im Sinne dieser
    /// Einstellung. Gibt die Anzahl gelöschter Sitzungen zurück. Der
    /// Observer erhält nur die Ids, die sich als UUID lesen lassen.
    pub async fn delete_ended_sessions_before(
        &self,
        cutoff: chrono::DateTime<Utc>,
    ) -> Result<u64, ChatSessionStoreError> {
        // `RETURNING` (SQLite >= 3.35) hands back exactly the removed ids in
        // the same statement (Issue #504).
        let rows = sqlx::query(
            "DELETE FROM chat_sessions WHERE ended_at IS NOT NULL AND ended_at < ? RETURNING id",
        )
        .bind(cutoff.to_rfc3339())
        .fetch_all(&self.pool)
        .await?;
        let ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| r.try_get::<String, _>("id").ok())
            .filter_map(|raw| Uuid::parse_str(&raw).ok())
            .collect();
        notify_removed(&self.removal, &ids).await;
        Ok(rows.len() as u64)
    }
}

/// Spec 0034, Abschnitt 8 (`list_chat_sessions`): Titel, Zeitpunkt,
/// Nachrichtenanzahl je vergangener Sitzung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatSessionSummary {
    pub id: Uuid,
    pub title: Option<String>,
    pub started_at: chrono::DateTime<Utc>,
    pub ended_at: Option<chrono::DateTime<Utc>>,
    pub message_count: i64,
}

fn parse_timestamp(raw: &str) -> Result<chrono::DateTime<Utc>, ChatSessionStoreError> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| ChatSessionStoreError::Backend(format!("ungültiger Zeitstempel: {e}")))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_blob;
#[cfg(test)]
mod tests_file_backups;
