### Security
- The stored sudo password is now only sent to a single `sudo` command, and only once sudo asks for it;
  chained or piped commands no longer receive it.
