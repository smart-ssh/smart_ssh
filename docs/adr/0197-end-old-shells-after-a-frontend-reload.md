# ADR 0197 — Ending old shells after a frontend reload

## Status

Accepted

## Context

A session can hold several terminals (issue #2241). A reloaded frontend knows
none of the terminal ids it opened before, so their shells would run on unseen.

## Decision

- The terminal area calls `close_all_terminals` once when it mounts, before it
  opens its own shell.
- The backend does not compare a list of ids sent by the frontend with the open
  ones.

## Consequences

- No list of live terminals has to be kept in step between both sides.
- While the interface shows one terminal per session, closing all is exact. An
  interface that shows several terminals has to call it once per session, not
  once per terminal.
