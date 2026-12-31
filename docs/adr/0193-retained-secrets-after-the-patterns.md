# ADR 0193 — Secrets moved from the byte-wise set to the redactor patterns

## Status

Accepted

## Context

When the server row of an open session is gone, the stored sudo password and
the one the session knows may differ, and one may contain the other. A rebuild
keeps both, as patterns. Values the session masks byte-wise run before the
patterns, so one lying inside a sudo password would cut it in pieces
(issue #2105).

## Decision

- Such a value moves to a per-session retained set, which never shrinks.
- Retained values, and byte-wise values lying inside one, are masked after the
  patterns, and every one of them is also part of the patterns. Otherwise
  another rule could mask a part first and leave the rest readable.
- The redactor is therefore built where it is installed, from parts the session
  keeps, and built again when a value is added that it has to contain.
- Display texts leave these values to the patterns and the pass after them.

## Consequences

- A retained value stays masked for the rest of the session, also if an
  extension withdraws it.
- Adding a value inside a retained one compiles the redactor again.
