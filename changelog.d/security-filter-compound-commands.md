### Security
- Deny rules and the hard blacklist now also apply to commands inside
  `if`/`while`/`until`/`case` blocks, after `!`, `time` and `coproc`, in
  function bodies, after a redirection in front of the command
  (`2>/dev/null cmd`), and behind further programs that run a command
  (`strace`, `ltrace`, `fakeroot`, `sshpass`, `unbuffer`, `rlwrap`, `gosu`,
  `su-exec`, `numactl`, `prlimit`, `cpulimit`, `proxychains`, `torsocks`,
  `eatmydata`, `bwrap`, `firejail`).
- `&>` followed by further words is checked both as bash reads it and as
  dash and ksh read it; the stricter result applies.
- A command with a redirection in front of it (`2>/dev/null docker ps`) is
  now checked like the same command with the redirection at the end, so a
  matching allow rule applies to it.
