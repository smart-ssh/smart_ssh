# ADR 0178 — Changing and deleting an AI provider: row and key in one transaction

## Status

Accepted · Issues: #2135, #2264

## Context

Deleting an AI provider used to read the provider, check that it is not active, delete its key in the credential store and then delete the row. Between check and delete a concurrent activation could make the provider active, and the key was already gone. Deleting the row first closes that race, but a failing key delete afterwards would leave a key without an owner: backups export it, backup validation rejects a credential with an unknown owner, and every change set validates the current state. The user cannot remove such a key because the provider no longer exists.

Updating a provider had the same gap: the fields were written first and the key afterwards, in a separate call. A failing key write left the fields changed although the user saw an error, and a provider deleted in between left a key without an owner.

## Decision

- `SqliteAiProviderStore::delete(id)` deletes the row (`DELETE … WHERE id = ? AND is_active = FALSE`, one statement, so the active-provider check cannot be overtaken) and every `secrets` row of this provider in one transaction. A secret belongs to the provider by `secret_owner`, a rule at least as wide as the one backup validation applies to provider keys (Spec 0109 C5, exactly `ai-provider:<uuid>`), so a delete removes at least everything validation treats as owned: the reference is `ai-provider:<uuid>` or `ai-provider:<uuid>:…`, and the UUID is parsed, so other spellings of the same id (upper case, without hyphens, in braces, with a `:…` suffix) are removed as well. The references are read and compared in Rust; no open prefix such as `ai-provider:` matches. If any statement fails, nothing is deleted.
- `SqliteAiProviderStore::update_fields(update, new_key)` writes the fields and, when `new_key` is given, the key (upsert on the `secrets` table) in one database transaction. The key is written only when the reference stored in the row the `UPDATE` returned (`RETURNING credential_ref`) is the provider's own `ai-provider:<id>`, so a provider deleted in between yields "not found" and no key; a row without a reference or with a foreign one rolls the whole update back and no other owner's secret is overwritten. If either statement fails, neither is changed. Without `new_key` the stored key is untouched. Observers are notified after the commit only.
- `app_logic::ai_provider_management::update` takes no credential store any more.
- The store reaches the `secrets` table directly. In production the `SqliteCredentialStore` and all other stores share one pool and one database, so this is the only way to get one transaction. This crosses the `CredentialStore` trait boundary on purpose and only for deleting and for writing a key together with the fields; reading and writing keys still go through the trait.
- A missing key is not an error (same as `CredentialStore::delete`).
- `app_logic::ai_provider_management::delete` makes no `CredentialStore` call after the transaction, and takes no credential store at all. AI-provider keys live in the database store (the production wiring uses `AppState.credential_store`, which is the database; the OS keychain no longer holds them), so a key in a store outside the database is out of scope; a second delete outside the transaction would reopen the window in which a concurrent activation leaves an active provider without its key, and its failure would be reported although the provider is gone.

## Consequences

- A failed delete or update changes nothing, so the error text "Nothing was changed" is true.
- The store knows the name of the `secrets` table; a change to that table must keep `delete` in step.
- Since #2272 (Spec 0109, C5) a key without a provider is left out of backups and change sets instead of failing them, and the next successful change set removes it from the database.
