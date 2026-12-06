//! Issue #1639: updating a stored provider activity entry in place.

use ssh_manager_core::ai::{ChatMessage, MessageContent};
use uuid::Uuid;

use crate::chat_session_store::{ChatSessionStoreError, SqliteChatSessionStore};

impl SqliteChatSessionStore {
    /// Issue #1639: replaces the stored provider activity entry with the same
    /// activity id (a later event of the provider updates its entry), keeping
    /// its position. Returns `false` when no such entry exists (the caller
    /// then appends it).
    pub async fn update_provider_activity(
        &self,
        session_id: Uuid,
        message: &ChatMessage,
    ) -> Result<bool, ChatSessionStoreError> {
        let MessageContent::ProviderActivity(activity) = &message.content else {
            return Ok(false);
        };
        let content_json = serde_json::to_string(&message.content).map_err(|e| {
            ChatSessionStoreError::Backend(format!(
                "MessageContent-Serialisierung fehlgeschlagen: {e}"
            ))
        })?;
        let result = sqlx::query(
            "UPDATE chat_messages SET content = ? \
             WHERE session_id = ? AND content_type = 'provider_activity' \
               AND json_extract(content, '$.ProviderActivity.id') = ?",
        )
        .bind(content_json)
        .bind(session_id.to_string())
        .bind(&activity.id)
        .execute(&self.pool)
        .await?;
        Ok(result.rows_affected() > 0)
    }
}
