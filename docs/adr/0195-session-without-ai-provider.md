# ADR 0195 — Sessions without an AI provider

## Status

Accepted

## Context

Connecting no longer needs an active AI provider (issue #2237). The session's
provider, rate-limit budget, name and model were mandatory fields.

## Decision

- They form one optional group, `AiConfig.chat`, so the compiler finds every
  reader. A provider object that always fails was rejected: every reader would
  have compiled unchanged, including those that must not send anything, such as
  the calls on disconnect.
- Commands that need the AI ask `Session::require_chat_provider` and fail with
  `AI_NO_ACTIVE_PROVIDER` before they change anything.
- The checks on an action do not read the chat provider. The second opinion and
  the injection check keep providers of their own.
- Note history: a proposal from an MCP client is stored as
  `Ai { provider: "MCP client", model: "unknown" }`, with and without a chat
  provider, because the chat model did not write that text. Without a chat
  provider, text the user takes over from the chat into a note is stored as
  `User`. The stored format and the schema stay as they are, and existing
  entries are not rewritten.

## Consequences

A session keeps its state for its lifetime: activating a provider later has an
effect on the next connect, not on an open session or its reconnect.
