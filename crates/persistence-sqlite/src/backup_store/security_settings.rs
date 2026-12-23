//! The security settings in a backup snapshot (Spec 0109, C1).

use sqlx::Row;
use uuid::Uuid;

use super::{kind, BackupStoreError};

/// One row of the `security_settings` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecuritySettingRow {
    pub key: String,
    /// JSON text of the value.
    pub value: String,
}

/// Whether the one-time move of the settings into the table is done.
async fn moved(conn: &mut sqlx::SqliteConnection) -> Result<bool, BackupStoreError> {
    sqlx::query_scalar::<_, i64>("SELECT settings_done FROM security_data_migration WHERE id = 1")
        .fetch_one(&mut *conn)
        .await
        .map(|done| done != 0)
        .map_err(|e| kind(&e))
}

/// The stored settings sorted by key, or `None` while the move of the
/// settings into the table is still pending: the table does not hold the
/// user's values yet, and an empty section would delete the tags and the
/// allow list on the device that imports the file.
pub(super) async fn read_if_moved(
    conn: &mut sqlx::SqliteConnection,
) -> Result<Option<Vec<SecuritySettingRow>>, BackupStoreError> {
    if moved(&mut *conn).await? {
        Ok(Some(read(&mut *conn).await?))
    } else {
        Ok(None)
    }
}

/// All stored settings, sorted by key.
async fn read(
    conn: &mut sqlx::SqliteConnection,
) -> Result<Vec<SecuritySettingRow>, BackupStoreError> {
    let rows = sqlx::query("SELECT key, value FROM security_settings ORDER BY key")
        .fetch_all(&mut *conn)
        .await
        .map_err(|e| kind(&e))?;
    Ok(rows
        .iter()
        .map(|r| SecuritySettingRow {
            key: r.get("key"),
            value: r.get("value"),
        })
        .collect())
}

/// Replaces the stored settings with `rows` (inside the caller's transaction).
pub(super) async fn replace(
    conn: &mut sqlx::SqliteConnection,
    rows: &[SecuritySettingRow],
) -> Result<(), BackupStoreError> {
    sqlx::query("DELETE FROM security_settings")
        .execute(&mut *conn)
        .await
        .map_err(|e| kind(&e))?;
    for row in rows {
        sqlx::query("INSERT INTO security_settings (key, value) VALUES (?, ?)")
            .bind(&row.key)
            .bind(&row.value)
            .execute(&mut *conn)
            .await
            .map_err(|e| kind(&e))?;
    }
    Ok(())
}

/// Key of the MCP allow list (a JSON array of server ids).
const MCP_ALLOWED_SERVERS_KEY: &str = "mcpServerAllowedServerIds";

/// Removes the ids of servers that leave the database from the MCP allow list
/// (inside the caller's transaction), so a server restored later under the
/// same id is not exposed to MCP clients without a new decision. Entries are
/// matched on the parsed id; other entries stay as stored. Only narrows. While
/// the move of the settings into the table is pending the list cannot be
/// edited, which is an error rather than "nothing to do".
pub(super) async fn forget_servers(
    conn: &mut sqlx::SqliteConnection,
    removed: &[Uuid],
) -> Result<(), BackupStoreError> {
    if removed.is_empty() {
        return Ok(());
    }
    if !moved(&mut *conn).await? {
        return Err(BackupStoreError::Database(
            "security settings not moved yet",
        ));
    }
    let stored: Option<String> =
        sqlx::query_scalar("SELECT value FROM security_settings WHERE key = ?")
            .bind(MCP_ALLOWED_SERVERS_KEY)
            .fetch_optional(&mut *conn)
            .await
            .map_err(|e| kind(&e))?;
    let Some(Ok(serde_json::Value::Array(entries))) = stored
        .as_deref()
        .map(serde_json::from_str::<serde_json::Value>)
    else {
        return Ok(());
    };
    let kept: Vec<serde_json::Value> = entries
        .iter()
        .filter(|entry| {
            entry
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .is_none_or(|id| !removed.contains(&id))
        })
        .cloned()
        .collect();
    if kept.len() == entries.len() {
        return Ok(());
    }
    sqlx::query("UPDATE security_settings SET value = ? WHERE key = ?")
        .bind(serde_json::Value::Array(kept).to_string())
        .bind(MCP_ALLOWED_SERVERS_KEY)
        .execute(&mut *conn)
        .await
        .map_err(|e| kind(&e))?;
    Ok(())
}
