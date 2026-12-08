### Security
- Commands on a server whose shell is not sh, bash, dash, ksh, ash (also BusyBox), mksh or posh (for example
  zsh, fish or Windows `cmd.exe`, also the local server on Windows), or whose
  shell could not be determined when connecting, now always require
  confirmation, even if an allow rule matches.
- A command with an unquoted parenthesis inside or as an argument now
  requires confirmation.
