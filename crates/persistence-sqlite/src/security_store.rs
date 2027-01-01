//! Issue #1719 (Spec 0101, A12.1): security settings and trusted host keys in
//! the encrypted database.
//!
//! Integrity comes from SQLCipher's page authentication; there is no
//! additional crypto here. A failing read is an error, never "no setting" or
//! "no known hosts": the callers decide what a failure means and none of them
//! may turn it into a relaxed default.
//!
//! The store is `async`; [`SqliteSecurityStore::host_keys_blocking`] and
//! friends exist for the synchronous `HostKeyStore` trait and go through
//! [`crate::runtime_bridge::block_on_io`], like the credential store.

use std::collections::HashSet;

use serde_json::Value;
use sqlx::sqlite::SqlitePool;
use sqlx::Row;
use tokio::runtime::Handle;
use uuid::Uuid;

use crate::error::{PersistenceError, PersistenceResult};

/// Key of the MCP allow list (a JSON array of server ids).
pub const MCP_ALLOWED_SERVERS_KEY: &str = "mcpServerAllowedServerIds";

/// One trusted host key: `(host, port, algorithm, raw key)`.
pub type HostKeyRecord = (String, u16, String, Vec<u8>);

/// Which parts of the one-time move out of the plain files are finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SecurityMigrationState {
    pub settings_done: bool,
    pub host_keys_done: bool,
    /// The MCP token may no longer be adopted from `settings.json`.
    pub mcp_token_done: bool,
}

/// See the module documentation.
#[derive(Clone)]
pub struct SqliteSecurityStore {
    pool: SqlitePool,
    handle: Handle,
}

fn decode_error(err: impl std::error::Error + Send + Sync + 'static) -> PersistenceError {
    PersistenceError::Connect(sqlx::Error::Decode(Box::new(err)))
}

/// Moves every committed change into the main database file and empties the
/// `-wal`. A move marker that only lives in the WAL could be undone by
/// deleting that file without the key (Spec 0101, A12.1); after this call it
/// is in the file that the page authentication covers. A checkpoint that
/// could not finish (`busy`) is an error: the caller must not treat the
/// marker as durable.
pub(crate) async fn checkpoint_truncate(pool: &SqlitePool) -> PersistenceResult<()> {
    let (busy, _, _): (i64, i64, i64) = sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
        .fetch_one(pool)
        .await?;
    if busy != 0 {
        return Err(PersistenceError::Connect(sqlx::Error::Protocol(
            "wal_checkpoint(TRUNCATE) was busy; the move marker is not durable yet".into(),
        )));
    }
    Ok(())
}

/// Whether the one-time move of the settings into the table is done.
pub(crate) async fn settings_moved(conn: &mut sqlx::SqliteConnection) -> Result<bool, sqlx::Error> {
    let done: i64 =
        sqlx::query_scalar("SELECT settings_done FROM security_data_migration WHERE id = 1")
            .fetch_one(&mut *conn)
            .await?;
    Ok(done != 0)
}

/// Fails while the move of the settings into the table is pending: the list
/// cannot be edited then, and "nothing to do" would be wrong.
pub(crate) async fn ensure_settings_moved(
    conn: &mut sqlx::SqliteConnection,
) -> Result<(), sqlx::Error> {
    if !settings_moved(conn).await? {
        return Err(sqlx::Error::Protocol(
            "the security settings are not moved into the database yet".into(),
        ));
    }
    Ok(())
}

/// Removes the entries of the MCP allow list for which `drop` is true (inside
/// the caller's transaction). Entries are matched on the parsed id, so every
/// UUID spelling goes; entries that are not ids stay as stored. Only narrows.
/// A stored list that is not valid JSON is an error.
async fn narrow_allow_list(
    conn: &mut sqlx::SqliteConnection,
    drop: impl Fn(&Uuid) -> bool,
) -> Result<(), sqlx::Error> {
    let stored: Option<String> =
        sqlx::query_scalar("SELECT value FROM security_settings WHERE key = ?")
            .bind(MCP_ALLOWED_SERVERS_KEY)
            .fetch_optional(&mut *conn)
            .await?;
    let Some(stored) = stored else {
        return Ok(());
    };
    let Value::Array(entries) =
        serde_json::from_str(&stored).map_err(|e| sqlx::Error::Decode(Box::new(e)))?
    else {
        return Ok(());
    };
    let kept: Vec<Value> = entries
        .iter()
        .filter(|entry| {
            entry
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .is_none_or(|id| !drop(&id))
        })
        .cloned()
        .collect();
    if kept.len() == entries.len() {
        return Ok(());
    }
    sqlx::query("UPDATE security_settings SET value = ? WHERE key = ?")
        .bind(Value::Array(kept).to_string())
        .bind(MCP_ALLOWED_SERVERS_KEY)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The security setting that holds the program per file type for "Open
/// locally" (Spec 0054, part 5).
pub const FILE_TYPE_PROGRAMS_KEY: &str = "fileTypeDefaultApps";

/// Creates `security_programs_settled` with its row inside the transaction
/// that marks a new database (store.rs). Same definition as migration 0040; a
/// test compares the two.
pub(crate) async fn mark_programs_settled(
    tx: &mut sqlx::SqliteConnection,
) -> PersistenceResult<()> {
    sqlx::query("CREATE TABLE IF NOT EXISTS security_programs_settled (id INTEGER PRIMARY KEY CHECK (id = 1))")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT OR IGNORE INTO security_programs_settled (id) VALUES (1)")
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// Removes the ids of deleted servers from the MCP allow list, so a server
/// restored later under the same id is not exposed to MCP clients without a
/// new decision. Inside the caller's transaction; an empty `removed` does
/// nothing, otherwise a pending settings move is an error.
pub(crate) async fn forget_servers(
    conn: &mut sqlx::SqliteConnection,
    removed: &[Uuid],
) -> Result<(), sqlx::Error> {
    if removed.is_empty() {
        return Ok(());
    }
    ensure_settings_moved(&mut *conn).await?;
    narrow_allow_list(&mut *conn, |id| removed.contains(id)).await
}

/// Removes every id without a row in `servers` from the MCP allow list (the
/// local pseudo-server's nil id stays). Inside the caller's transaction.
pub(crate) async fn forget_missing_servers(
    conn: &mut sqlx::SqliteConnection,
) -> Result<(), sqlx::Error> {
    let present: HashSet<Uuid> = sqlx::query_scalar::<_, String>("SELECT id FROM servers")
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    narrow_allow_list(&mut *conn, |id| !id.is_nil() && !present.contains(id)).await
}

impl SqliteSecurityStore {
    pub fn new(pool: SqlitePool, handle: Handle) -> Self {
        Self { pool, handle }
    }

    /// [`forget_servers`] in its own transaction: all or none.
    pub async fn forget_servers(&self, removed: &[Uuid]) -> PersistenceResult<()> {
        let mut tx = self.pool.begin().await?;
        forget_servers(&mut tx, removed).await?;
        tx.commit().await?;
        Ok(())
    }

    /// [`forget_missing_servers`] in its own transaction. Also allowed while
    /// the settings move is pending: the move sweeps what it adopted before
    /// it is marked done.
    pub async fn forget_missing_servers(&self) -> PersistenceResult<()> {
        let mut tx = self.pool.begin().await?;
        forget_missing_servers(&mut tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Closes the pool shared with the other stores and waits for the
    /// connections; the last one checkpoints the WAL. Called at exit; later
    /// calls fail.
    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Test-only: makes `host_keys` fail (the table is renamed away) until
    /// `restore_host_key_reads_for_tests` runs; the keys stay in the file.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn break_host_key_reads_for_tests(&self) {
        sqlx::query("ALTER TABLE known_host_keys RENAME TO known_host_keys_away")
            .execute(&self.pool)
            .await
            .expect("test database renames the host key table");
    }

    /// Test-only: undoes `break_host_key_reads_for_tests`.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn restore_host_key_reads_for_tests(&self) {
        sqlx::query("ALTER TABLE known_host_keys_away RENAME TO known_host_keys")
            .execute(&self.pool)
            .await
            .expect("test database renames the host key table");
    }

    pub async fn migration_state(&self) -> PersistenceResult<SecurityMigrationState> {
        let row = sqlx::query(
            "SELECT settings_done, host_keys_done, mcp_token_done FROM security_data_migration WHERE id = 1",
        )
        .fetch_one(&self.pool)
        .await?;
        Ok(SecurityMigrationState {
            settings_done: row.get::<i64, _>("settings_done") != 0,
            host_keys_done: row.get::<i64, _>("host_keys_done") != 0,
            mcp_token_done: row.get::<i64, _>("mcp_token_done") != 0,
        })
    }

    /// Whether the program per file type is settled without a legacy file: a
    /// database created empty carries the row from its creation on (written
    /// with the move markers, in one transaction). Without the row, the
    /// start-up may take over the entry of `settings.json` once.
    pub async fn programs_settled(&self) -> PersistenceResult<bool> {
        let row = sqlx::query("SELECT COUNT(*) AS n FROM security_programs_settled WHERE id = 1")
            .fetch_one(&self.pool)
            .await?;
        Ok(row.get::<i64, _>("n") != 0)
    }

    pub async fn mark_settings_done(&self) -> PersistenceResult<()> {
        sqlx::query("UPDATE security_data_migration SET settings_done = 1 WHERE id = 1")
            .execute(&self.pool)
            .await?;
        checkpoint_truncate(&self.pool).await
    }

    pub async fn mark_mcp_token_done(&self) -> PersistenceResult<()> {
        sqlx::query("UPDATE security_data_migration SET mcp_token_done = 1 WHERE id = 1")
            .execute(&self.pool)
            .await?;
        checkpoint_truncate(&self.pool).await
    }

    /// [`Self::mark_mcp_token_done`] for synchronous callers.
    pub fn mark_mcp_token_done_blocking(&self) -> PersistenceResult<()> {
        crate::runtime_bridge::block_on_io(&self.handle, self.mark_mcp_token_done())
    }

    pub async fn mark_host_keys_done(&self) -> PersistenceResult<()> {
        sqlx::query("UPDATE security_data_migration SET host_keys_done = 1 WHERE id = 1")
            .execute(&self.pool)
            .await?;
        checkpoint_truncate(&self.pool).await
    }

    // ----- security settings -------------------------------------------

    /// Every stored security setting, sorted by key. A value that is not
    /// valid JSON is an error, not a missing setting.
    pub async fn all_settings(&self) -> PersistenceResult<Vec<(String, Value)>> {
        let rows = sqlx::query("SELECT key, value FROM security_settings ORDER BY key")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|row| {
                let text: String = row.get("value");
                let value = serde_json::from_str(&text).map_err(decode_error)?;
                Ok((row.get("key"), value))
            })
            .collect()
    }

    pub async fn get_setting(&self, key: &str) -> PersistenceResult<Option<Value>> {
        let text =
            sqlx::query_scalar::<_, String>("SELECT value FROM security_settings WHERE key = ?")
                .bind(key)
                .fetch_optional(&self.pool)
                .await?;
        text.map(|t| serde_json::from_str(&t).map_err(decode_error))
            .transpose()
    }

    /// Writes all `settings` in one transaction, replacing existing values:
    /// either every value is stored or none.
    pub async fn set_settings(&self, settings: &[(&str, Value)]) -> PersistenceResult<()> {
        let mut tx = self.pool.begin().await?;
        for (key, value) in settings {
            let text = serde_json::to_string(value)
                .map_err(|err| PersistenceError::Connect(sqlx::Error::Encode(Box::new(err))))?;
            sqlx::query(
                "INSERT INTO security_settings (key, value) VALUES (?, ?) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(key)
            .bind(text)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    // ----- trusted host keys -------------------------------------------

    pub async fn host_keys(&self) -> PersistenceResult<Vec<HostKeyRecord>> {
        let mut conn = self.pool.acquire().await?;
        host_keys_in(&mut conn).await
    }

    /// Stores `raw_key`, replacing the key of the same host, port and algorithm.
    pub async fn upsert_host_key(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        raw_key: &[u8],
    ) -> PersistenceResult<()> {
        let mut conn = self.pool.acquire().await?;
        upsert_host_key_in(&mut conn, host, port, algorithm, raw_key).await
    }

    /// Like [`Self::upsert_host_key`], but only if `still_valid` accepts the
    /// keys stored for `host` and `port`. Reading, deciding and writing share
    /// one write transaction (`BEGIN IMMEDIATE`), so no other writer gets in
    /// between. Returns whether the key was written, and the keys that were
    /// read.
    pub async fn upsert_host_key_if(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        raw_key: &[u8],
        still_valid: impl FnOnce(&[HostKeyRecord]) -> bool + Send,
    ) -> PersistenceResult<(bool, Vec<HostKeyRecord>)> {
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut stored = host_keys_in(&mut tx).await?;
        stored.retain(|(h, p, _, _)| h == host && *p == port);
        let write = still_valid(&stored);
        if write {
            upsert_host_key_in(&mut tx, host, port, algorithm, raw_key).await?;
        }
        tx.commit().await?;
        Ok((write, stored))
    }

    /// Replaces every trusted key with `records` in one transaction.
    pub async fn replace_host_keys(&self, records: &[HostKeyRecord]) -> PersistenceResult<()> {
        let mut tx = self.pool.begin().await?;
        replace_host_keys_in(&mut tx, records).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Back to the state before the move: no settings, no marker. For tests
    /// that run the move on a store a test fixture already marked done.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn reset_settings_move(&self) -> PersistenceResult<()> {
        sqlx::query("DELETE FROM security_settings")
            .execute(&self.pool)
            .await?;
        sqlx::query("UPDATE security_data_migration SET settings_done = 0 WHERE id = 1")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Test-only: the state of a database created empty (see
    /// [`Self::programs_settled`]).
    #[cfg(any(test, feature = "test-support"))]
    pub async fn mark_programs_settled_for_tests(&self) -> PersistenceResult<()> {
        sqlx::query("INSERT OR IGNORE INTO security_programs_settled (id) VALUES (1)")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Makes every later insert of the programs per file type fail, while
    /// other settings can still be written.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn fail_file_type_program_inserts(&self) -> PersistenceResult<()> {
        sqlx::query(
            "CREATE TRIGGER injected_program_failure BEFORE INSERT ON security_settings \
             WHEN NEW.key = 'fileTypeDefaultApps' \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END",
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Makes every later insert into `table` (for `security_settings` also every
    /// update) fail, after reads still work. For
    /// tests of a move that fails at the write (a closed pool would already
    /// fail the first read).
    #[cfg(any(test, feature = "test-support"))]
    pub async fn fail_inserts_into(&self, table: &str) -> PersistenceResult<()> {
        assert!(
            matches!(table, "security_settings" | "known_host_keys"),
            "unexpected table {table}"
        );
        // `table` is one of the two literals asserted above.
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "CREATE TRIGGER injected_failure_{table} BEFORE INSERT ON {table} \
             BEGIN SELECT RAISE(ABORT, 'injected write failure'); END"
        )))
        .execute(&self.pool)
        .await?;
        // The settings are also edited in place (the allow list on a delete).
        if table == "security_settings" {
            sqlx::query(
                "CREATE TRIGGER injected_update_failure_security_settings \
                 BEFORE UPDATE ON security_settings \
                 BEGIN SELECT RAISE(ABORT, 'injected write failure'); END",
            )
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    // ----- synchronous entry points ------------------------------------

    /// [`Self::host_keys`] for synchronous callers.
    pub fn host_keys_blocking(&self) -> PersistenceResult<Vec<HostKeyRecord>> {
        crate::runtime_bridge::block_on_io(&self.handle, self.host_keys())
    }

    /// [`Self::upsert_host_key`] for synchronous callers.
    pub fn upsert_host_key_blocking(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        raw_key: &[u8],
    ) -> PersistenceResult<()> {
        crate::runtime_bridge::block_on_io(
            &self.handle,
            self.upsert_host_key(host, port, algorithm, raw_key),
        )
    }

    /// [`Self::upsert_host_key_if`] for synchronous callers.
    pub fn upsert_host_key_if_blocking(
        &self,
        host: &str,
        port: u16,
        algorithm: &str,
        raw_key: &[u8],
        still_valid: impl FnOnce(&[HostKeyRecord]) -> bool + Send,
    ) -> PersistenceResult<(bool, Vec<HostKeyRecord>)> {
        crate::runtime_bridge::block_on_io(
            &self.handle,
            self.upsert_host_key_if(host, port, algorithm, raw_key, still_valid),
        )
    }

    /// [`Self::migration_state`] for synchronous callers.
    pub fn migration_state_blocking(&self) -> PersistenceResult<SecurityMigrationState> {
        crate::runtime_bridge::block_on_io(&self.handle, self.migration_state())
    }

    /// [`Self::get_setting`] for synchronous callers.
    pub fn get_setting_blocking(&self, key: &str) -> PersistenceResult<Option<Value>> {
        crate::runtime_bridge::block_on_io(&self.handle, self.get_setting(key))
    }

    /// [`Self::set_settings`] for synchronous test code.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_settings_blocking(&self, settings: &[(&str, Value)]) -> PersistenceResult<()> {
        crate::runtime_bridge::block_on_io(&self.handle, self.set_settings(settings))
    }
}

/// Stores `raw_key` on the caller's connection, replacing the key of the same
/// host, port and algorithm.
async fn upsert_host_key_in(
    conn: &mut sqlx::SqliteConnection,
    host: &str,
    port: u16,
    algorithm: &str,
    raw_key: &[u8],
) -> PersistenceResult<()> {
    sqlx::query(
        "INSERT INTO known_host_keys (host, port, algorithm, raw_key) VALUES (?, ?, ?, ?) \
         ON CONFLICT(host, port, algorithm) DO UPDATE SET raw_key = excluded.raw_key",
    )
    .bind(host)
    .bind(i64::from(port))
    .bind(algorithm)
    .bind(raw_key)
    .execute(conn)
    .await?;
    Ok(())
}

/// Replaces every trusted key with `records` on the caller's connection, so
/// the caller decides what shares the transaction (a backup import).
pub(crate) async fn replace_host_keys_in(
    conn: &mut sqlx::SqliteConnection,
    records: &[HostKeyRecord],
) -> PersistenceResult<()> {
    sqlx::query("DELETE FROM known_host_keys")
        .execute(&mut *conn)
        .await?;
    for (host, port, algorithm, raw_key) in records {
        upsert_host_key_in(conn, host, *port, algorithm, raw_key).await?;
    }
    Ok(())
}

/// Reads every trusted key on the caller's connection, so a backup writer
/// sees the rows of its own transaction.
pub(crate) async fn host_keys_in(
    conn: &mut sqlx::SqliteConnection,
) -> PersistenceResult<Vec<HostKeyRecord>> {
    let rows = sqlx::query(
        "SELECT host, port, algorithm, raw_key FROM known_host_keys \
         ORDER BY host, port, algorithm",
    )
    .fetch_all(&mut *conn)
    .await?;
    rows.into_iter()
        .map(|row| {
            let port: i64 = row.get("port");
            let port = u16::try_from(port).map_err(decode_error)?;
            Ok((
                row.get("host"),
                port,
                row.get("algorithm"),
                row.get("raw_key"),
            ))
        })
        .collect()
}
