# 0187 – Recognising names of standard input in a word

## Status

Accepted

## Context

The filter has to decide, from the text of one word, whether a shell or
`source` could read its code from standard input (spec 0002 §4). The word can
use brace lists, wildcards, a home directory and `..`. The decision must only
err towards asking, and must not take noticeably long for any command below the
length limit.

## Decision

- Each component is compiled once into the set of known names it can stand for;
  all later steps cost the same whatever its length.
- Brace expansion is the only step that grows the input. It is capped at 2048
  produced characters per word; above that the word counts as stdin.
- All words of one command (evaluation or risk rating) share one work limit of
  512 Ki units. A word, and every word brace expansion builds, costs 32 units
  plus its length; a repeated word costs nothing. Above the limit a word
  counts as stdin. A command at the length limit made of distinct plain words
  stays below it. The limit is held per thread by a guard that cannot cross an
  `await`, so the many places that analyse a segment need no extra parameter.
- Extended groups (`@(…)`) are read as `*`. Words are matched after quoting is
  gone, so a quoted `]`, `!` or `-` in a bracket expression cannot be told from
  an operator: everything from a `[` to the last `]` of a component is read as
  `*`, and a component with an unfinished bracket expression matches any name.
  Neither rewrite knows about brackets, so the word as written and each brace
  alternative without the `@(…)` rewrite are matched as well.
- A wildcard component that can match `..` is an unknown directory that can
  also lead up.
- Wildcards are only expanded for the script word and option values, not for
  the arguments of a script.
- A script word or option value that is only a home directory (`~`,
  `"$HOME"`) counts, as the value of `HOME` is unknown.
- A home directory is any directory: the rest of the word also counts when it
  is the end of a name of stdin, provided it ends in `stdin` or a descriptor
  number. Without that condition every `~/script` would ask.
- The same condition applies behind a leading expansion or `**`
  (`"$APP_DIR/deploy.sh"`). A component with an expansion stands for any
  name, so `bash "$SCRIPT"` asks. A component with a written extension
  (`"$DIR/$name.sh"`) is none of the names of stdin, so it does not count.
- What the shell can turn into several words is not read as a path. An option,
  an option value, the script word or the code word of `-c` with an unquoted
  expansion or substitution, `"$@"`-like expansion or unquoted `{` (other than
  the bare word `{}`) asks, wherever that stands
  in the word; in options and option values an unquoted wildcard does too. A
  Python module name with an expansion or pattern asks, and so does an option
  word with any expansion, quoted or not, as its letters are unknown. One broad rule instead
  of exceptions by position (an unknown beginning, `$HOME`): each exception
  left notations that split after all. The price is a confirmation for
  ordinary calls such as `bash $HOME/deploy.sh`.
- The words behind a Python module are its arguments. They are still read as
  options, so that nothing that asked before stops asking, but the rules above
  do not apply to them. For `cProfile`, `profile` and `trace` the words up to
  the script are read like a script word.
- Known limit: behind a fixed directory name in quotes (`"scripts/$NAME"`) the word
  does not count, although the filter does not know the value and it could
  lead out of the directory with `..`.
- `+s` counts like `-s`, although not every shell documents it.

## Consequences

Some unusual words ask for confirmation although a shell usually would not read
stdin for them (a very large brace list, a file called `[`, `~/fd/0`). Relative names that
reach stdin only from a particular working directory are not recognised.
