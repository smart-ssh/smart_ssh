//! The security settings in a backup snapshot (Spec 0109, C1).

use sqlx::Row;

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

/// Removes the ids of servers a change set deletes from the MCP allow list.
pub(super) async fn forget_servers(
    conn: &mut sqlx::SqliteConnection,
    removed: &[uuid::Uuid],
) -> Result<(), BackupStoreError> {
    crate::security_store::forget_servers(conn, removed)
        .await
        .map_err(|e| kind(&e))
}

/// After an import's rows are written: the MCP allow list names only servers
/// of the imported result. Without a settings section in the file the local
/// list stays, so replacing servers needs the settings move to be done.
pub(super) async fn forget_missing_servers(
    conn: &mut sqlx::SqliteConnection,
    had_section: bool,
    replaced_servers: bool,
) -> Result<(), BackupStoreError> {
    if !had_section && replaced_servers {
        crate::security_store::ensure_settings_moved(&mut *conn)
            .await
            .map_err(|e| kind(&e))?;
    }
    crate::security_store::forget_missing_servers(conn)
        .await
        .map_err(|e| kind(&e))
}
