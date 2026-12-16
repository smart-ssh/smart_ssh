# ADR 0177 — Deleting an AI provider: row and key in one transaction

## Status

Accepted · Issue: #2135

## Context

Deleting an AI provider used to read the provider, check that it is not active, delete its key in the credential store and then delete the row. Between check and delete a concurrent activation could make the provider active, and the key was already gone. Deleting the row first closes that race, but a failing key delete afterwards would leave a key without an owner: backups export it, backup validation rejects a credential with an unknown owner, and every change set validates the current state. The user cannot remove such a key because the provider no longer exists.

## Decision

- `SqliteAiProviderStore::delete(id, credential)` deletes the row (`DELETE … WHERE id = ? AND is_active = FALSE`, one statement, so the active-provider check cannot be overtaken) and the `secrets` row of `credential` in one database transaction. If either statement fails, nothing is deleted.
- The store reaches the `secrets` table directly. In production the `SqliteCredentialStore` and all other stores share one pool and one database, so this is the only way to get one transaction. This crosses the `CredentialStore` trait boundary on purpose and only for deletion; reading and writing keys still go through the trait.
- A missing key is not an error (same as `CredentialStore::delete`).
- Credential stores that are not in the database (the OS keychain, the in-memory store of tests): the transaction removes nothing there. `app_logic::ai_provider_management::delete` calls `CredentialStore::delete` after the transaction; for the database store that call is a no-op. If it fails for a store outside the database, the provider is already gone and the error is reported; the leftover key lives outside the database, so backups and change sets are not affected.

## Consequences

- With the database store (the production default) a failed delete changes nothing, so the error text "Nothing was changed" is true.
- The store knows the name of the `secrets` table; a change to that table must keep `delete` in step.
