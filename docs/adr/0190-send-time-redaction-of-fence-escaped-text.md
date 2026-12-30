# ADR 0190 — Send-time redaction of fence-escaped text

## Status

Accepted

## Context

Stored history entries that were fenced as untrusted content (rolling summary,
remote file, server text, OS banner) hold `&`, `<` and `>` as entities. A
secret with one of these characters, learned after the entry was stored, no
longer matches the send-time re-redaction (issue #2363). Redacting the reused
summary before fencing would not cover entries fenced at ingest.

## Decision

- The send-time pass redacts every message text, action error and question
  twice, both times reading the unredacted text: as stored, and as its
  entity-decoded view. Everything either pass masks is masked; the rest keeps
  its stored form.
- The view looks through three escaping levels (`&amp;`, `&lt;`, `&gt;` only):
  a summary written by the model from fenced text is escaped once more when it
  is fenced again.
- The redactor only returns text, so masked ranges are located by finding the
  text between the placeholders in the input again. What cannot be placed
  counts as masked.

## Consequences

- Deeper escaping and other entity spellings are not covered
  (`THREAT-MODEL.md`).
- Locating masks in the output is heuristic and may mask more than needed. A
  redactor that exposes its masked ranges would remove it.
