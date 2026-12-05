### Security
- Deny rules, the hard blacklist and the risk rating now also see the command
  that programs such as `watch`, `su -c`, `find -exec`, `ssh host`, `tmux`,
  `screen`, `parallel`, `systemd-run`, `cmd /C` and PowerShell run. A Deny
  rule such as `rm *` therefore also applies to `find … -delete`.
- Where the command such a program runs cannot be read (stdin, keys sent to a
  session, encoded commands), the call needs confirmation.
