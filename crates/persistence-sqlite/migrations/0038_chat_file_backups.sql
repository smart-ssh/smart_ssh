-- Issue #1953: the server-side backups the app made in a saved chat before an
-- AI file write overwrote a file. Functional state of the chat (like its
-- messages): the entries share the chat's lifetime through the cascade, so a
-- chat delete, the retention cleanup and a server delete remove them. Not part
-- of the encrypted backup export (Spec 0109, C2).

CREATE TABLE chat_file_backups (
    id              TEXT PRIMARY KEY,
    chat_session_id TEXT NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    original_path   TEXT NOT NULL,
    backup_path     TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    via_sudo        INTEGER NOT NULL DEFAULT 0 CHECK (via_sudo IN (0, 1)),
    UNIQUE (chat_session_id, backup_path)
);

CREATE INDEX idx_chat_file_backups_chat ON chat_file_backups(chat_session_id, created_at);
