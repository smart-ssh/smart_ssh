### Security
- Commands that hide an evaluating option of `printf`, `wait`, `compgen`, `complete` or `mapfile` behind an unquoted `$?`/`$!`/`$#`, a redirection or a `--` that is an option's value now ask for confirmation.
