//! Issue #1953: the server-side backups of a saved chat (Spec 0020, §4.2/§7).
//!
//! Functional state of the chat, not an activity record (ADR 0161): the AI
//! context lists the entries and an extension can remove one. The rows hang
//! on `chat_sessions` with `ON DELETE CASCADE`, so they live and die with the
//! chat. Paths are stored only after the caller checked that the session's
//! redactor leaves them unchanged (Spec 0034, §3).

use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use super::{ChatSessionStoreError, SqliteChatSessionStore};

/// One recorded backup of a chat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatFileBackup {
    pub id: Uuid,
    pub chat_session_id: Uuid,
    /// The file the app overwrote.
    pub original_path: String,
    /// Where the previous content was copied to.
    pub backup_path: String,
    pub created_at: DateTime<Utc>,
    /// The backup was made through the sudo fallback.
    pub via_sudo: bool,
}

impl SqliteChatSessionStore {
    /// Stores one entry for `chat_session_id`. Returns the new entry, or
    /// `None` when the chat already has an entry for `backup_path` (the unique
    /// key) or the chat no longer exists — nothing changes then.
    pub async fn add_file_backup(
        &self,
        chat_session_id: Uuid,
        original_path: &str,
        backup_path: &str,
        via_sudo: bool,
    ) -> Result<Option<ChatFileBackup>, ChatSessionStoreError> {
        let id = Uuid::new_v4();
        let created_at = Utc::now();
        let result = sqlx::query(
            "INSERT INTO chat_file_backups \
             (id, chat_session_id, original_path, backup_path, created_at, via_sudo) \
             SELECT ?, id, ?, ?, ?, ? FROM chat_sessions WHERE id = ? \
             ON CONFLICT (chat_session_id, backup_path) DO NOTHING",
        )
        .bind(id.to_string())
        .bind(original_path)
        .bind(backup_path)
        .bind(created_at.to_rfc3339())
        .bind(via_sudo)
        .bind(chat_session_id.to_string())
        .execute(&self.pool)
        .await?;
        if result.rows_affected() == 0 {
            return Ok(None);
        }
        Ok(Some(ChatFileBackup {
            id,
            chat_session_id,
            original_path: original_path.to_string(),
            backup_path: backup_path.to_string(),
            created_at,
            via_sudo,
        }))
    }

    /// The entries of a chat, newest first. An unknown chat has none.
    pub async fn list_file_backups(
        &self,
        chat_session_id: Uuid,
    ) -> Result<Vec<ChatFileBackup>, ChatSessionStoreError> {
        let rows = sqlx::query(
            "SELECT id, original_path, backup_path, created_at, via_sudo \
             FROM chat_file_backups WHERE chat_session_id = ? \
             ORDER BY created_at DESC, rowid DESC",
        )
        .bind(chat_session_id.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let corrupt = |reason: String| ChatSessionStoreError::CorruptContent {
                    message_id: row.get::<String, _>("id"),
                    reason,
                };
                let id = Uuid::parse_str(&row.get::<String, _>("id"))
                    .map_err(|e| corrupt(e.to_string()))?;
                let created_at = DateTime::parse_from_rfc3339(&row.get::<String, _>("created_at"))
                    .map_err(|e| corrupt(e.to_string()))?
                    .with_timezone(&Utc);
                Ok(ChatFileBackup {
                    id,
                    chat_session_id,
                    original_path: row.get("original_path"),
                    backup_path: row.get("backup_path"),
                    created_at,
                    via_sudo: row.get("via_sudo"),
                })
            })
            .collect()
    }

    /// One entry of a chat; `None` when the id is unknown or belongs to
    /// another chat.
    pub async fn get_file_backup(
        &self,
        chat_session_id: Uuid,
        entry_id: Uuid,
    ) -> Result<Option<ChatFileBackup>, ChatSessionStoreError> {
        Ok(self
            .list_file_backups(chat_session_id)
            .await?
            .into_iter()
            .find(|entry| entry.id == entry_id))
    }

    /// Number of entries of a chat.
    pub async fn count_file_backups(
        &self,
        chat_session_id: Uuid,
    ) -> Result<usize, ChatSessionStoreError> {
        let n: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM chat_file_backups WHERE chat_session_id = ?")
                .bind(chat_session_id.to_string())
                .fetch_one(&self.pool)
                .await?;
        Ok(usize::try_from(n).unwrap_or(0))
    }

    /// Drops one entry of a chat; `false` when there was none.
    pub async fn drop_file_backup(
        &self,
        chat_session_id: Uuid,
        entry_id: Uuid,
    ) -> Result<bool, ChatSessionStoreError> {
        let result =
            sqlx::query("DELETE FROM chat_file_backups WHERE id = ? AND chat_session_id = ?")
                .bind(entry_id.to_string())
                .bind(chat_session_id.to_string())
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }
}
