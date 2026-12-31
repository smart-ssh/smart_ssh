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
   read piece (`cat <<< "drop table t" > >(psql)`). The check is a plain
   substring match on those three sequences, so it also rates harmless reads
   red: `grep 'drop table' <(zcat dump.gz)`, or any read command whose
   argument (e.g. an awk program) contains such a sequence (accepted false
   positives).
5. `dd of=` is red for any path with a `dev/` component (`of=/../dev/sdb`,
   `of=//dev/sdb`); a text check cannot resolve `..`, so it errs towards asking.
   The server-axis patterns are also matched on the quote- and backslash-free form of the
   command, so quotes and backslashes inside a word (`fi"nd"`, `zfs
   des\troy`, `drop\ table t`) do not hide it. A redirection operator written
   directly after an option or sub-command (`<`, `>`, `&>`) ends the word like a
   blank does. A relative `of=` target of `dd` is red when a `cd`/`pushd` of the
   command, or of an enclosing command whose `-c` or runner code contains the
   `dd`, leads into a path with a component named `dev` (also behind `builtin`,
   an assignment or a bare `cd` after `HOME=` was set); `~/dev/project` is an
   accepted false positive. The archive/transfer check also resolves its
   arguments against the `cd` targets and the `-C`/`--directory` option, and
   knows the secret directories `.azure`, `.terraform.d`, `.config/gcloud`. It
   reads the directory option in its glued, cluster and long-prefix spellings,
   resolves repeated relative `-C` options against each other, matches relative
   glob words (`.s*`) component by component and ignores trailing `/.`.

- Accepted false positives of the every-piece rule: `grep -i 'drop table'
  a.sql; ls`, `grep -E 'drop table|truncate table' x.sql`, `grep … | wc -l`,
  `grep … 2>&1` are rated red.
- Out of scope, still false negatives: `sed` command `e`, `LESSOPEN`,
  writing the statement to a file and then `psql -f`. `awk`
  with `system()` or `print | "psql"` is red only when the statement is in the
  same argument (covered by
  `awk_system_and_pipe_to_client_with_statement_are_red`); a client started by
  a read tool that inherits the statement on stdin is not detected.

## Accepted consequences

Mentioning a statement is rated like running it: `echo "drop table t" > f`,
`git commit -m "drop table x"`, editor calls with the text, and
`bash -c "grep 'drop table' f"`-style wrappers ask for confirmation. Not
rated: `$(printf …)`-built statements, `truncate <table>`, `mysqladmin drop`
and `dropdb` (no `drop table` text).

## Known gaps (follow-up)

Text forms that still evade the statement match and are tracked in a
follow-up issue: nested and MySQL-versioned SQL comments (`DROP /* a /* b */ c
*/ TABLE t`, `/*!50000DROP*/ TABLE t`), `$'…'` ANSI-C quoting (`psql -c
$'DROP\tTABLE t'`), `\r` line ends, and shell expansions (parameter, command, brace, glob) inside any word the patterns look at.
Three further classes were found in review and are not matched either: a
pager option or environment of a tool in the read-tool exemption, an option
cluster of `sgdisk` after the zap letter, and `g`-prefixed GNU tool names other
than `gtar`. The
filter engine still applies to all of them.

## `find -delete`

Its pattern is anchored to the command word `find` (optionally
path-qualified) and looks for `-delete` as a later whole argument, so
`grep -- -delete notes.txt` and `find . -name '*.log'` stay unrated.

Working-directory classes before a relative `dd` target that are not followed
(the `dd` is then not rated red): a `cd` whose target cannot be determined
followed by further `cd` steps, a `cd` variable set indirectly (in an outer
shell, through a two-argument `cd` or `eval`), and the working-directory
options of `env` and `sudo`; also tilde and `/proc` spellings of the current
directory as the `of=` target. Redirection forms handled by the shared filter
lexer/resolver (a combined output redirection between a command and its
sub-command in a later chain segment, a redirection glued to the command word
behind a wrapper) are tracked in their own follow-up issue. The filter engine
still applies to all of them.

The secret-directory archive check reads its directory words both ways: with
the shell redirection words and without them, and keeps what either reading
finds. A redirection before the value of `-C` / `--directory`, between `cd` and
its operand, or between `tar` and its dash-less bundle (several in a row
included) therefore does not hide the directory, and `gtar` is handled like
`tar`. A redirection operator that contains `&`, `|` or `;` (`>&2`, `>|f`,
`&>f`, ksh93 `>;f`), a named descriptor (`{fd}>f`) and a redirection glued to
`cd`/`pushd` do not cut the `cd` either (a quoted or escaped `cd` word counts too). In the word
splitter shared with the `sftp-server` check, `&>f` keeps both readings: bash reads one redirection,
a POSIX shell such as dash `&` followed by `>f`, so the word still starts a new stage. A single
unquoted digit before `>` is a descriptor in POSIX shells, but tcsh hands it to the program. A quoted
number, a number of several digits and any `{...}` word are descriptors only in some POSIX-like shells
(the others hand the word to the program, and shells accept different names inside the braces, so the
contents are not looked at). The latter words are read both
ways (as an argument and as a redirection) by the `sftp-server` walk, the `cd` operand and the
archive directory check. The `sftp-server` walk reads each distinct doubtful word on its own (every
combination, a finding ends the walk), while the `cd` operand and the archive check read all of them
together or none. A redirection word is still read for a program name and for code it hands to a
shell (`sh <<< 'sftp-server'`); only its effect on the command position is skipped.

The `sftp-server` walk has one more reading in front of these: the words split at the `&`, `|` and `;`
of redirection operators too, none of them skipped. The word behind such an operator may then start a
command, also behind a shell keyword or a launcher the walk does not know. A single digit is also read
as an argument (tcsh), but only behind an operator with `&`, `|` or `;`: behind a plain `<` or `>` the
target word is taken for the command. This reading is how the check split words before redirections
were read, so its rating is nowhere lower than it was then; it keeps some false alarms
(`ls {fd}>&- sftp-server`).

The `cd` operand has the same kind of additional reading: the segments of the unchanged command text,
cut at the `&`, `|` or `;` of an operator, are read next to the segments with the operators joined, and
both results count. There the redirection target may stand as an assignment or wrapper in front of the
`cd` (`>|x=1 cd dir`). An operand that cannot be assessed in one reading does not erase what the other
finds.

The `sftp-server` walk is bounded three ways: more than six distinct doubtful words, code strings
nested too deep, or more work than one budget allows. The budget is shared by all readings and all
nesting levels, and a code string is checked once per level, not once per reading. A walk that hits a
bound is not assessable: the command asks and, within the command length limit, is rated red, so no
bound rates a command milder than a full walk would. A command in which no word names `sftp-server` has nothing to find and is not
walked.

Every read command of a segment gets the archive and bulk-read checks, not only the first. The first
reading of an operand that cannot be assessed (a variable, a glob) still makes the check ask; the
other reading is still evaluated. The work budget of the secret-path check and its limit of candidate
directories are unchanged.

Archive/transfer commands that pack a whole credential directory are followed
through `cd` steps and `tar` directory options (`-C`, `--directory`, option
clusters, old-style bundles without a dash). The check is deliberately broad
and asks rather than emulating the shell:

- Any word with a bracket expression (class, negation, range) asks when it is
  relative to a `cd`/`-C` base; an absolute word with a bracket segment matches
  every secret directory name of that depth.
- Only `tar` and `gtar` take a bundle without a dash; it reads as many following words
  as a possible argument as the bundle has letters (`tar czf x.tgz f1 … f10`
  stays unrated; `scp`, `rsync`, `zip` have no such bundle). The window is
  counted only while every word is a plain literal (letters and digits, Unicode ones included, and
  `_ - . / , + : @ % =`, not part of a redirection, no expansion, no unusual
  blank, not the start of a new stage). From the first word that is not,
  every following word is read as a possible directory: parenthesised glob
  groups and qualifiers, redirection forms (`>|`, `>&|`), zsh extended-glob
  characters and the like are not emulated one by one. This costs a few extra
  credential notices for `tar` with globs or redirections; plain `tar` with
  many literal file names stays free of them. A dashed cluster
  reads only the next word (and the first word behind redirection words); GNU `tar` rejects a dashed cluster with several
  argument letters before `C`, so there is nothing further to follow.
- The check follows at most 512 candidate base directories (repeated relative
  `-C`) and has one work budget for the whole command (path normalisation is
  charged at its real cost); either limit exhausted makes the command ask.

Not followed: working-directory changes through `cd -`/`OLDPWD`, `CDPATH`, and
a `HOME` set at run time (also for the relative `dd` target, and beyond the
`cd`-step limit); `tar` options from the environment (`TAR_OPTIONS`);
`bsdtar`'s own option spellings; brace expansion; and shell-option globbing
(`dotglob`, `extglob`) for archives; zsh glob qualifiers (`*(D)`, `.ssh(/)`)
and zsh-specific glob syntax for archives. The filter engine still applies to all of
them.
