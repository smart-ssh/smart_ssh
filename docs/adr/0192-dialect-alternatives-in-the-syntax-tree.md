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
- Versions and shells that read differently are separate dialects, nine in
  all: bash 3.2, 4.0–5.2, 5.3; dash/posh/`sh`; BusyBox ash; ksh93; mksh; and
  ksh93 and mksh in POSIX mode, which read `&>` and `&>>` as background
  operators but keep the other extensions. The table has 23 points.
- When the dialects being followed disagree, the list element (a list in the
  input, in a substitution or in the body of a compound command; the innermost
  one) is undone and read once per group. The groups go on until they stand at
  the same offset with no here-document pending and the same token read ahead.
  A group that fails inside a substitution or a body, ends it elsewhere or
  leaves a here-document pending there makes the element around it be read per
  group, so that the failure stays in its branch and the here-document body
  reaches it. The result is a `Command::Alt` with one program per group: in
  place of the one command where the groups differ only there, else as the only
  command of a list. Groups that read the same lists are merged. Here-document
  bodies that the groups read differently hold a `PartKind::Alternative`.
- `$'…'` and `$"…"` end where the shells without them end the word, too. They
  are a `PartKind::Alternative` inside the word, and nothing is read again.
  Exceptions, which use the list-level node: an escaped quote in `$'…'` (the
  word ends elsewhere) and an expansion other than a plain `$name` inside
  `$"…"` (both readings would copy its tree, which doubles with every level).
- `$[…]` is a `PartKind::Alternative` inside the word, too, where its text is
  one piece: it then ends at the same place for every shell and holds no
  expansion whose tree would be copied. Any other `$[…]` uses the list-level
  path, as do `{name}>` and an extended glob.
- A word with a part that a dialect refuses (process or function
  substitution, extended glob) is read to its end and then fails as a whole,
  so that the branches can join again. The same holds for a here-document body
  with such a part.
- A refused operator is an opaque node; the text after it is read on, so that
  the branches can join again. Where what a shell runs after the refused text
  cannot be known (a `[[` condition with operators, up to its `]]` or the end
  of the input; `namespace` of ksh93), the opaque node covers all of it.
- bash 3.2 (for `$(…)`, `<(…)`) and the shells without function substitution
  (for `${ …;}`) look for the end of the construct without reading its
  commands. A second scan finds that end. Where it differs for `$(…)` or
  `<(…)`, the branch of bash 3.2 refuses the rest. The result of a scan is
  cached per offset and the scan of the outermost construct serves those inside
  of the same kind (`(` or `${`), so the scans add at most one pass per kind.
- For `${ …;}` every shell's reading is refused where the scan finds another
  end, or where comments or here-documents make the end uncertain. Quoting or
  braces in the body of a quoted one refuse the shells without the form.
- A `}` in a subscript (`${x[…}…]}`) is refused for every dialect: bash, dash
  and BusyBox ash can end the expansion there.
- A check on a word can answer differently for the two readings of a quoted
  part (a `>&` target that is expanded again, text hidden in arithmetic). The
  element is then read per group, so that only the branch whose reading fails
  the check is refused.
- ksh93 can take a `$((` for `$(` and a subshell and run its text, for a `}`
  in the unquoted text of the expression or a parenthesis in double quotes
  (observed with ksh93u+m). The Korn branch then refuses the rest. The other
  shells keep the arithmetic, so ordinary expressions stay one reading.
- Nested lists, function substitution bodies and compound bodies are memoized
  by offset and dialect set; without the entries per set, every level of
  nesting reads the levels inside it once per group again. Failures and splits
  are kept as well. The trees are shared. A smaller set reads the text again;
  a tree it takes over is restricted to that set once, the restricted tree is
  kept, and copying it counts as work.

## Consequences

- Each point has at most three readings. One element that mixes points can be
  read in up to one group per dialect (nine), a constant. A byte is part of at
  most three distinct commands (the same command listed for several groups
  counts once), per substitution level: a byte inside `$(…)` is also part of the
  commands around it. Points that move the start of a command and points that move
  its end can combine to more, and a list of the input where that happens is
  kept unread as a whole.
- Where the groups differ in exactly one command of one list, only that command
  is a `Command::Alt`; else both branches repeat the commands of the list around
  the divergence. A difference in a compound command outside its bodies (a
  condition like `[[`, a loop word) makes the whole command the alternative.
- A reading that fails as a whole (a refused word) makes the whole list element
  of that branch opaque, including the commands before the part. The shell
  refuses that text too.
- The filter does not use the parser yet, so no verdict changes.
