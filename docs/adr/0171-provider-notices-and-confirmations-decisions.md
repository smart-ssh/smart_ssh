# ADR 0171 — Provider notices and confirmations: storage, ids and side calls

## Status

Accepted · Issue: #1639 · Spec 0006

## Context

The issue left open how provider activity notices are stored, what happens to ids a provider chooses, and what a question means outside a visible chat turn.

## Decision

- **Storage:** an activity notice is a new message kind (`provider_activity`, migration 0032) in the chat history, so a reload shows one up-to-date entry per id. It is dropped from everything sent to a model.
- **Ids are verbatim or refused:** ids are match keys for the provider, so they are never truncated or redacted. A notice with an empty, over-long or redactor-changed id is dropped; a question with a malformed id, duplicate option ids or more than eight options is refused (answered as cancelled) instead of being cut. A question that reuses the id of an open one is ignored without an outcome, so the open one gets exactly one.
- **Text order:** control characters are stripped first, then the text is redacted, then truncated, so neither a split secret nor a cut secret survives.
- **Side calls refuse:** nobody can answer in a side call (title, compaction, notes, second opinion); the collector resolves the question as cancelled on the provider that asked.
- **Wrappers forward `resolve_confirmation`:** like `disable_web_research`, the trait default does nothing, so a wrapper that omits it leaves the provider waiting.

## Consequences

- A provider that sends a nine-option question gets `Cancelled` and nothing is shown.
- An id reused in a later turn replaces the earlier entry (open point for the display issue).
