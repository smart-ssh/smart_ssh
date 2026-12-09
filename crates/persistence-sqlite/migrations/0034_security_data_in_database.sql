-- Issue #1719 (Spec 0101, A12.1): security settings and trusted host keys live
-- in the encrypted database instead of the plain files `settings.json` and
-- `host_keys.json`, so that a party that can write those files but does not
-- have the database key cannot weaken a confirmation or pre-trust a host key.

-- Trusted host keys: one key per host, port and SSH algorithm (Spec 0005).
CREATE TABLE known_host_keys (
    host      TEXT    NOT NULL,
    port      INTEGER NOT NULL,
    algorithm TEXT    NOT NULL,
    raw_key   BLOB    NOT NULL,
    PRIMARY KEY (host, port, algorithm)
);

-- The security keys of `settings.json` (`SECURITY_KEYS` / `SECURITY_KEY_PREFIXES`
-- in app-logic). `value` is the JSON text of the value.
CREATE TABLE security_settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- The one-time move out of the files (settings, host keys, MCP token). A flag
-- is set after the values were written, read back and compared, or at creation
-- for a database created empty (nothing in the files belongs to it); the file
-- is cleaned up after that.
-- A database created empty by the encrypted start-up path gets this table with
-- all flags set before the first migration runs, hence IF NOT EXISTS /
-- OR IGNORE. The same definition is in `SqliteProfileStore::mark_new_database_moved`
-- (store.rs); a test compares the two.
CREATE TABLE IF NOT EXISTS security_data_migration (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    settings_done   INTEGER NOT NULL DEFAULT 0 CHECK (settings_done IN (0, 1)),
    host_keys_done  INTEGER NOT NULL DEFAULT 0 CHECK (host_keys_done IN (0, 1)),
    mcp_token_done  INTEGER NOT NULL DEFAULT 0 CHECK (mcp_token_done IN (0, 1))
);

INSERT OR IGNORE INTO security_data_migration (id, settings_done, host_keys_done, mcp_token_done) VALUES (1, 0, 0, 0);
