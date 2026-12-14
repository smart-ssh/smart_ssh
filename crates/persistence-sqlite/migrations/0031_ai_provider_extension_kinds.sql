-- Issue #1637: AI provider kinds contributed by the embedding application.
-- `provider_type` gains the value 'extension'; the kind id and its settings
-- (JSON) live in the new columns `extension_kind` / `extension_settings`
-- (NULL for the built-in kinds). `credential_ref` becomes nullable: NULL only
-- for an extension kind that needs no credential.
--
-- The CHECK constraint and the NOT NULL cannot be altered in SQLite, so the
-- table is rebuilt (rows, columns, the single-active index kept). sqlx runs a
-- migration in a transaction where `PRAGMA foreign_keys = OFF` has no effect:
-- dropping `ai_provider_configs` therefore fires the `ON DELETE SET NULL` of
-- `chat_sessions.ai_provider_id`. The references are saved in a temp table
-- and restored after the rebuild.

CREATE TEMP TABLE chat_session_provider_refs AS
    SELECT id, ai_provider_id FROM chat_sessions WHERE ai_provider_id IS NOT NULL;

CREATE TABLE ai_provider_configs_new (
    id                          TEXT PRIMARY KEY,
    provider_type               TEXT NOT NULL CHECK (
        provider_type IN ('openai', 'anthropic', 'generic_openai_compatible', 'ollama', 'extension')
    ),
    display_name                TEXT NOT NULL,
    base_url                    TEXT,
    model                       TEXT NOT NULL,
    supports_native_tool_calling BOOLEAN NOT NULL DEFAULT TRUE,
    credential_ref              TEXT,
    is_active                   BOOLEAN NOT NULL DEFAULT FALSE,
    created_at                  TEXT NOT NULL,
    updated_at                  TEXT NOT NULL,
    extra_headers               TEXT NOT NULL DEFAULT '[]',
    attestation_url             TEXT,
    max_tokens_override         INTEGER,
    web_research_enabled        BOOLEAN NOT NULL DEFAULT TRUE,
    extension_kind              TEXT,
    extension_settings          TEXT,
    CHECK (
        (provider_type = 'extension' AND extension_kind IS NOT NULL AND extension_settings IS NOT NULL)
        OR (provider_type != 'extension' AND extension_kind IS NULL AND extension_settings IS NULL
            AND credential_ref IS NOT NULL)
    )
);

INSERT INTO ai_provider_configs_new
    (id, provider_type, display_name, base_url, model, supports_native_tool_calling,
     credential_ref, is_active, created_at, updated_at, extra_headers, attestation_url,
     max_tokens_override, web_research_enabled)
SELECT id, provider_type, display_name, base_url, model, supports_native_tool_calling,
       credential_ref, is_active, created_at, updated_at, extra_headers, attestation_url,
       max_tokens_override, web_research_enabled
FROM ai_provider_configs;

DROP TABLE ai_provider_configs;
ALTER TABLE ai_provider_configs_new RENAME TO ai_provider_configs;

CREATE UNIQUE INDEX idx_ai_provider_single_active
    ON ai_provider_configs(is_active) WHERE is_active = TRUE;

UPDATE chat_sessions
   SET ai_provider_id = (SELECT r.ai_provider_id FROM chat_session_provider_refs r WHERE r.id = chat_sessions.id)
 WHERE id IN (SELECT id FROM chat_session_provider_refs);

DROP TABLE chat_session_provider_refs;
