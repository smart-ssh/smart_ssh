# ADR 0192 — Dialect alternatives in the syntax tree

## Status

Accepted

## Context

bash, the POSIX shells and the Korn shells read some text differently in ways
that change which commands run (issue #1988). Reading the whole input once per
dialect would duplicate every command and multiply with nesting.

## Decision

- `crates/shell-syntax/src/dialect.rs` holds the dialects, the sets and one
  table per divergence point. The tokenizer and the parser ask it; they do not
  branch on dialect names.
- Versions and shells that read differently are separate dialects: bash 3.2,
  4.0–5.2, 5.3; dash/posh/`sh`; BusyBox ash; ksh93; mksh.
- When the dialects being followed disagree, the list element (a list in the
  input, in a substitution or in the body of a compound command; the innermost
  one) is undone and read once per group. The groups go on until they stand at the same offset with no here-document pending and the
  same token read ahead. A group that fails inside a substitution or a body,
  ends it elsewhere or leaves a here-document pending there makes the element
  around it be read per group, so that the failure stays in its branch and the
  here-document body reaches it. The
  result is a `Command::Alt` that is the only command of a list, with one
  program per group. Groups that read the same lists are merged.
- `$'…'` and `$"…"` end where the shells without them end the word, too. They
  are a `PartKind::Alternative` inside the word, and nothing is read again.
  Exceptions, which use the list-level node: an escaped quote in `$'…'` (the
  word ends elsewhere) and an expansion other than a plain `$name` inside
  `$"…"` (both readings would copy its tree, which doubles with every level).
- Any other difference inside a word (`$[…]`, `{name}>`, an extended glob) uses
  the list-level node. There is no alternative node for a single command.
- A word with a part that a dialect refuses (process or function
  substitution, extended glob) is read to its end and then fails as a whole,
  so that the branches can join again.
- A reading the shell refuses is an opaque node; the text after the operator is
  read on, so that the branches can join again.
- Nested lists are memoized by offset. Without this, an element that splits
  after a substitution was read would read the substitution again at every
  level.

## Consequences

- Each point has at most
  three readings; one element that mixes points can be read in as many groups
  as there are dialects (seven), still a constant.
- The branch node is coarser than a word or a single command: both branches
  repeat the commands of the list around the divergence. A difference in a
  compound command outside its bodies (a condition like `[[`, a loop word)
  splits the list that holds the whole command.
- A refused reading makes the whole list element of that branch opaque,
  including the commands before the operator. The shell refuses that text too.
- The filter does not use the parser yet, so no verdict changes.
