### Security
- An option word of `sudo`, `doas` or a wrapper with an expansion in it
  (`-"$X"`, `$OPT`, `-k{,D}`) now always needs confirmation, and Deny rules,
  the hard blacklist and the risk rating check every command it may stand for.
- The command behind such prefixes is also found past shell comments,
  no-break spaces, `$'…'` escapes and substitutions as option values,
  including in `eval`, `trap` and `alias` code and in subshells and groups.
