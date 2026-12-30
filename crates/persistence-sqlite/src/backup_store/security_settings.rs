//! The security settings in a backup snapshot (Spec 0109, C1).

use sqlx::Row;

use super::{kind, BackupStoreError};

/// The program per file type (`FILE_TYPE_PROGRAMS_KEY` in app-logic, issue
/// #2111) is a path on this device: it is neither written to a backup nor
/// touched by an import, so a backup file can never set a program to start.
const DEVICE_KEY: &str = "fileTypeDefaultApps";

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
    let rows = sqlx::query("SELECT key, value FROM security_settings WHERE key <> ? ORDER BY key")
        .bind(DEVICE_KEY)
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

/// Replaces the stored settings (except the device key) with `rows` (inside the caller's transaction).
pub(super) async fn replace(
    conn: &mut sqlx::SqliteConnection,
    rows: &[SecuritySettingRow],
) -> Result<(), BackupStoreError> {
    sqlx::query("DELETE FROM security_settings WHERE key <> ?")
        .bind(DEVICE_KEY)
        .execute(&mut *conn)
        .await
        .map_err(|e| kind(&e))?;
    for row in rows.iter().filter(|row| row.key != DEVICE_KEY) {
        sqlx::query("INSERT INTO security_settings (key, value) VALUES (?, ?)")
            .bind(&row.key)
            .bind(&row.value)
            .execute(&mut *conn)
            .await
            .map_err(|e| kind(&e))?;
    }
    Ok(())
}

/// Removes the ids of servers a change set deletes from the MCP allow list.
pub(super) async fn forget_servers(
    conn: &mut sqlx::SqliteConnection,
    removed: &[uuid::Uuid],
) -> Result<(), BackupStoreError> {
    crate::security_store::forget_servers(conn, removed)
        .await
        .map_err(|e| kind(&e))
}

/// Before a write that stores servers under ids the writer chose (import,
/// change set): drops every allow-list entry that has no server yet, so the
/// write cannot bring an old entry back to life, even if the sweep at start-up
/// failed. A pending settings move is an error: the list is then still in
/// `settings.json` and would be adopted with the old entry.
pub(super) async fn sweep_before_writing_servers(
    conn: &mut sqlx::SqliteConnection,
) -> Result<(), BackupStoreError> {
    crate::security_store::ensure_settings_moved(&mut *conn)
        .await
        .map_err(|e| kind(&e))?;
    forget_missing_servers(conn).await
}

/// Removes every allow-list entry without a server.
pub(super) async fn forget_missing_servers(
    conn: &mut sqlx::SqliteConnection,
) -> Result<(), BackupStoreError> {
    crate::security_store::forget_missing_servers(conn)
        .await
        .map_err(|e| kind(&e))
}
