# ADR 0174 — Security settings and host keys in the database: cache, write order, backup

## Status

Accepted · Issue: #1719 · Spec 0101 A12.1, Spec 0109 C1/C2/I5, Spec 0005

## Context

Security settings and trusted host keys moved from plain files (`settings.json`, `host_keys.json`) into the encrypted database, so that writing next to the database without the key can no longer pre-trust a host or relax a confirmation. The host-key trait is synchronous (it is called from inside the SSH handshake callback), the database access is asynchronous.

## Decision

- **In-memory cache for host keys, database first.** `DatabaseHostKeyStore` loads the table once at start and answers `check` from memory. `trust` writes the database first and changes memory only after a successful write, so memory is never ahead of the database. A read failure at start is fatal and has its own dialog text (no file to check or delete).
- **Blocking bridge.** The synchronous callers reach the database through `persistence_sqlite::runtime_bridge` (like the credential store). That needs a multi-thread runtime; tests that go through it use `#[tokio::test(flavor = "multi_thread")]`.
- **Security settings are not cached.** Each read goes to the database. Until the one-time move out of `settings.json` is marked done, readers and writers fail, so every reader takes its fail-safe direction (confirm, do not share). The move never overwrites a value the database already has.
- **Backup carries the settings as an optional section** (type 9, Spec 0109 F7), not the MCP token. A backup without the section leaves the local settings untouched on import; one with it replaces them in the import transaction. Change sets (#670) do not touch them. One exception for both (#2082): they narrow the MCP allow list, which only names servers that exist. The alternative of leaving them out would have made a restored installation silently weaker than the one backed up (confirmations back on defaults); this is why Spec 0109 C2 changed.
- **Host keys are replaced inside the import transaction** (Spec 0109 I5, #2036), like the security settings: the `known_host_keys` rows change together with the other data or not at all. The in-memory cache reloads from the database after the commit; a reload that fails then empties the cache (nothing is trusted) and makes the store refuse: `check` answers a mismatch for every host, never "unknown", and `trust` fails, until a later reload succeeds or the app restarts, and is reported as a notice in the summary, not as an error, because the data is committed. This replaced the earlier "pending" marker, which existed only while the keys sat outside the transaction. The same refusal covers everything that would otherwise read the empty cache as complete: the connect flow and "Test connection" answer `HOST_KEYS_RESTART_REQUIRED` instead of a prompt, and an export, a safety backup or the start of an import (preview, also into empty data) is refused with that code (the cache and the flag are read under one lock). Change sets (#670) write changed host keys the same way. A marker left in `secrets` by an earlier version is deleted by a migration without being applied: the device keeps its current trusted keys, which errs towards asking again, never towards silent trust.

## Consequences

- A start with an unreadable settings file or a failed move keeps the security settings in their strict direction until a later start completes the move.
- Old programs reading a new backup skip the optional section; they restore everything else and lose the settings, which is the behaviour they had before.
