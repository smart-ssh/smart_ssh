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
2. A segment is exempt only when its first command word (after
   sudo/wrapper resolution) is a search or read tool: `grep`, `egrep`,
   `fgrep`, `zgrep`, `rg`, `ag`, `ack`, `less`, `more`, `cat`, `zcat`,
   `head`, `tail`, `bat`, `awk`, `gawk`, `sed -n`.
3. The exemption is per segment. The classifier rates every segment and the
   whole command; the whole command may start with `grep` and so be exempt,
   while a later `| psql -c "drop table t"` segment is still rated red.
4. A read-tool stage that holds the statement and pipes into a stage that is
   not a read tool is rated red too (`cat <<< "drop table t" | psql`,
   `awk 'BEGIN{print "drop table t"}' | psql`). The whole command is split
   naively on `;`, `&`, newline and `|`, which can only rate higher.

## Accepted consequences

- False positives ask for a confirmation: `echo … > file`, `git commit -m
  "drop table x"`, editor calls, and `bash -c "grep … 'drop table' …"`
  (the wrapper hides the first word of the outer segment).
- False negatives remain where the statement is built at run time
  (`psql -c "$(printf 'dr%s' 'op table t')"`) or hidden in an `awk`/`sed -n`
  program, because the classifier is a text check and the filter engine still
  applies. `truncate <table>` without `table`, `mysqladmin drop` and `dropdb`
  are not covered.

## `find -delete`

Its pattern is anchored to the command word `find` (optionally
path-qualified) and looks for `-delete` as a later whole argument, so
`grep -- -delete notes.txt` and `find . -name '*.log'` stay unrated.
