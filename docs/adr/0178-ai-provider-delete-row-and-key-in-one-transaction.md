# ADR 0178 — Deleting an AI provider: row and key in one transaction

## Status

Accepted · Issue: #2135

## Context

Deleting an AI provider used to read the provider, check that it is not active, delete its key in the credential store and then delete the row. Between check and delete a concurrent activation could make the provider active, and the key was already gone. Deleting the row first closes that race, but a failing key delete afterwards would leave a key without an owner: backups export it, backup validation rejects a credential with an unknown owner, and every change set validates the current state. The user cannot remove such a key because the provider no longer exists.

## Decision

- `SqliteAiProviderStore::delete(id, credential)` deletes the row (`DELETE … WHERE id = ? AND is_active = FALSE`, one statement, so the active-provider check cannot be overtaken) and the `secrets` row of `credential` in one database transaction. If either statement fails, nothing is deleted.
- The store reaches the `secrets` table directly. In production the `SqliteCredentialStore` and all other stores share one pool and one database, so this is the only way to get one transaction. This crosses the `CredentialStore` trait boundary on purpose and only for deletion; reading and writing keys still go through the trait.
- A missing key is not an error (same as `CredentialStore::delete`).
- `app_logic::ai_provider_management::delete` makes no `CredentialStore` call after the transaction, and takes no credential store at all. AI-provider keys live in the database store (the production wiring uses `AppState.credential_store`, which is the database; the OS keychain no longer holds them), so a key in a store outside the database is out of scope; a second delete outside the transaction would reopen the window in which a concurrent activation leaves an active provider without its key, and its failure would be reported although the provider is gone.

## Consequences

- A failed delete changes nothing, so the error text "Nothing was changed" is true.
- The store knows the name of the `secrets` table; a change to that table must keep `delete` in step.
- Since #2272 (Spec 0109, C5) a key without a provider is left out of backups and change sets instead of failing them, and the next successful change set removes it from the database.
