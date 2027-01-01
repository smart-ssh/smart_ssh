# ADR 0198: A verdict field inside a line, with nothing else to go by

## Status

Accepted

Relates to: docs/specs/0074-verdict-parser-escalation-wins.md (A6, A7),
issue #2555

## Decision

A field that is not at the start of a line may raise a verdict, never lower it
or decide alone. If neither a field at the start of a line nor the word rule
gives a verdict, such a field counts only when it names the highest level
(`red`, `yes`); below that there is no verdict.

## Reason

The highest level can only make the outcome stricter, so it cannot be the
lower reading that a quoted field would otherwise cause. It also keeps compact
JSON with the verdict after the reason (`{"reason":"…","verdict":"yes"}`)
reporting a suspected injection. Ignoring inner fields entirely would turn that
into "not checked", which does not set the session's suspicion flag.

## Consequence

Compact JSON with the verdict after the reason and a value below the highest
(`no`, `none`, `yellow`) gives no verdict, so the next action needs
confirmation. The prompts ask for `VERDICT:` in the first line, which is not
affected.
