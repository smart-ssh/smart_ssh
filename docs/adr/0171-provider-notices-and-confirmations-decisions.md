# ADR 0171 — Provider notices and confirmations: storage, ids and side calls

## Status

Accepted · Issue: #1639, #1810 · Spec 0006

## Context

The issue left open how provider activity notices are stored, what happens to ids a provider chooses, and what a question means outside a visible chat turn.

## Decision

- **Storage:** an activity notice is a new message kind (`provider_activity`, migration 0032) in the chat history, so a reload shows one up-to-date entry per id. It is dropped from everything sent to a model.
- **Ids are verbatim or refused:** ids are match keys for the provider, so they are never truncated or redacted. A notice with an empty, over-long, control-character or redactor-changed id is dropped (the same id rule applies to confirmations and their option ids); a question with a malformed id, duplicate option ids or more than eight options is refused (answered as cancelled) instead of being cut. A question that reuses the id of an open one is ignored without an outcome, so the open one gets exactly one.
- **Text order:** control characters are dropped, the text is redacted, bidi characters and separators are handled, it is redacted again and only then truncated, so no cut secret survives. What the redactor finds on the text as received and with escape sequences removed is masked on top of these passes (`redact_display_text`), never before them, and no printable text is cut for being part of a sequence.
- **Side calls refuse:** nobody can answer in a side call (title, compaction, notes, second opinion); the collector resolves the question as cancelled on the provider that asked. The exception is a side call on the session's own provider (rolling summary, auto-title, note proposal): a question whose id is open in the chat turn gets no outcome there, so the user's answer stays the one outcome for that id; the check and the cancel happen atomically under the registry lock. Answer, cancel and cancel-all also resolve while holding that lock, so a side call never sees an id as not open between its removal and its outcome. Side calls on a separate provider instance (second opinion, injection check, note shrink) still cancel, because their ids cannot collide with the chat turn's. We chose to ignore a colliding id on the shared provider rather than give side calls an id namespace: a namespace would need the provider's cooperation on every request id, while ignoring keeps the user's answer the single outcome without touching provider ids.
- **Wrappers forward `resolve_confirmation`:** like `disable_web_research`, the trait default does nothing, so a wrapper that omits it leaves the provider waiting.
- **Known limitation, pre-registration window:** between the provider emitting a question on the chat stream and the chat turn registering it, a side call on the session's own provider can receive the same id, find it not open and cancel it. The chat turn then still registers and shows the request, and the user's answer or a later cancel (turn stopped or ended, session closed or dropped) sends a second outcome for the same id. Providers must use a fresh request id for every request on one instance (never reuse one, not after settlement, not across concurrent streams) and treat the first outcome per id as final. Given that, this fails closed (the first outcome is a refusal); a provider that reuses ids can let an earlier outcome decide a later question, which is its own responsibility, and no built-in provider sends questions today. We chose to document it rather than add an id namespace or remember recently refused ids and check them in `register`: that is extra state with no user benefit while no provider asks. The alternative (a recently-refused-ids check in `register`) is worth revisiting when one does. Reused ids between registrations are a separate matter (#1824).
- **Lock rule:** when the session resolves through its registry, `resolve_confirmation` is called while the confirmation registry lock is held (side calls on a separate provider instance resolve without it), so implementations must not block or call back into the session.

## Consequences

- A provider that sends a nine-option question gets `Cancelled` and nothing is shown.
- An id reused in a later turn replaces the earlier entry (open point for the display issue).
