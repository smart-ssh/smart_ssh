# ADR 0167 — Destructive SQL is rated red anywhere in a command

## Status

Accepted

Betrifft: Spec 0026, Issue #1725

## Problem

`drop database`, `drop schema`, `drop table` and `truncate table` destroy
data, but the classifier only sees the command text, not which program runs
the SQL. A first version required one of 14 SQL client words in the same
command. That missed `mysqlsh`, `cockroach sql`, `trino`, `beeline` and every
client nobody listed, and it rated `grep -i 'drop table' mysql.log` red.

## Decision

1. The statement is matched anywhere in a command, without regard to a
   client (comments may replace whitespace: `DROP/**/DATABASE`).
2. The statement is matched once on the unsplit text, so quoting, `;` inside
   a statement or SQL comments (`/* */`, `-- …`, `# …` up to the newline)
   cannot hide it.
3. The only exemption is a command made purely of read pieces. The text is
   split naively on `;`, `&`, `|` and newline (also inside quotes, in `|&`
   and `2>&1`); every non-empty piece must start (after sudo/wrapper
   resolution) with a search or read tool: `grep`, `egrep`, `fgrep`, `zgrep`,
   `rg`, `ag`, `ack`, `less`, `more`, `cat`, `zcat`, `head`, `tail`, `bat`,
   `awk`, `gawk`, `sed -n`. The naive split can only turn an exemption into a
   rating, never the reverse.
4. Process substitution (`>(`, `<(`, `=(`) anywhere in the text removes the
   exemption, because it can feed the statement to a client from inside a
   read piece (`cat <<< "drop table t" > >(psql)`).

- Accepted false positives of the every-piece rule: `grep -i 'drop table'
  a.sql; ls`, `grep -E 'drop table|truncate table' x.sql`, `grep … | wc -l`,
  `grep … 2>&1` are rated red.
- Out of scope, still false negatives: `sed` command `e`, `LESSOPEN`, quote
  concatenation, writing the statement to a file and then `psql -f`. `awk`
  with `system()` or `print | "psql"` is red (covered by
  `awk_system_and_pipe_to_client_with_statement_are_red`).

## `find -delete`

Its pattern is anchored to the command word `find` (optionally
path-qualified) and looks for `-delete` as a later whole argument, so
`grep -- -delete notes.txt` and `find . -name '*.log'` stay unrated.
