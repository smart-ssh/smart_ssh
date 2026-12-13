### Security
- Commands with parameter expansions other than `$name`/`${name}` (e.g. `${VAR:-default}`), with `$[...]`,
  or with builtins that evaluate variable values as numbers (`let`, `declare -i`, ...) now ask for confirmation.
