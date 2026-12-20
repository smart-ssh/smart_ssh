-- Issue #2247: new message kind `action_error` (the text of a failed action,
-- stored like every other message in `content`). The `CHECK` constraint on
-- `content_type` cannot be altered in SQLite, so the same technique as in
-- `0032_...`: recreate the table, copy the rows unchanged (old rows keep
-- `text`), rename, recreate the unique index. Earlier migrations stay
-- byte-identical (sqlx checks checksums).

PRAGMA foreign_keys = OFF;

CREATE TABLE chat_messages_new (
    id              TEXT PRIMARY KEY,
    session_id      TEXT NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
    role            TEXT NOT NULL CHECK (role IN ('user', 'assistant', 'action_result')),
    content_type    TEXT NOT NULL CHECK (
        content_type IN ('text', 'command_result', 'action_rejected', 'document', 'web_activity', 'extension', 'question', 'provider_activity', 'action_error')
    ),
    content         BLOB NOT NULL,   -- JSON text (Spec 0036, Abschnitt 3)
    sequence        INTEGER NOT NULL,
    created_at      TEXT NOT NULL
);

INSERT INTO chat_messages_new (id, session_id, role, content_type, content, sequence, created_at)
SELECT id, session_id, role, content_type, content, sequence, created_at FROM chat_messages;

DROP TABLE chat_messages;
ALTER TABLE chat_messages_new RENAME TO chat_messages;

CREATE UNIQUE INDEX idx_chat_messages_session ON chat_messages(session_id, sequence);

PRAGMA foreign_keys = ON;
