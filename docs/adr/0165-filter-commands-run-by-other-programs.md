# ADR 0165 — Filter: commands that another program runs

## Status

Accepted

Betrifft: Spec 0002 (Abschnitt 4.6), Spec 0026, ADR 0107

## Problem

Many programs run a command they get as arguments: `watch`, `su -c`,
`runuser`, `sg`, `systemd-run`, `taskset`, `nsenter`, `unshare`, `pkexec`,
`find -exec`, `ssh host …`, `tmux`, `screen`, `parallel`, `kubectl exec`,
`docker exec`, `cmd /C`, `powershell -Command` and others. The filter read
the command line of a fixed list of pass-through wrappers (`env`,
`timeout`, …) and of `sh -c`; for the other programs, the command they run
was only part of their arguments. Deny rules, the hard blacklist and the
risk rating are anchored at the start of a command and are meant to apply
to the command that actually runs. The risk classifier also had its own
list of such programs, apart from the filter's.

## Decision

1. Programs that run their remaining arguments directly and only have
   options in front (`systemd-run`, `taskset`, `nsenter`, `chrt`, `unshare`,
   `setpriv`, `pkexec`, `run0`) are
   pass-through wrappers, with option tables read like `getopt_long`. An
   option that is not in a table is read both ways (with and without a value),
   so a Deny rule applies to either reading.
2. Programs that run a command line in another way are read by their own
   parser (`filter::command_runners`): the joined arguments a shell runs
   (`watch`, `ssh`, `su -c`, `tmux new`), the arguments after the options
   (`screen`, `find -exec`, `docker exec`), the arguments with the
   replacement strings filled in (`parallel`), the command-valued settings of
   `git -c`, and the strings passed to `system()` and the like in code of
   another language (`awk`, `python -c`, `lua -e`). Each such command line is
   evaluated by the filter engine as a command of its own, and rated by the
   risk classifier like the code of `sh -c`. `parallel` gives one line per
   job while all of them together stay within a bound of the call's length
   and none holds a further `parallel` call; otherwise the first job, each
   argument once, and `Confirm`. Copies per job are thus never multiplied
   again at a deeper level. `find -delete` is checked like
   `rm -r` on the starting points.
3. The wrapped command needs no Allow rule of its own, as for `env` and
   `timeout`: the rule that matches the call decides what no rule of the
   wrapped command decides. Every other result of its evaluation counts — a
   Deny or Confirm rule, the hard blacklist, a redirection, a part that
   cannot be analysed. So `Allow "watch *"` still lets `watch df -h` run, while
   `watch "rm -rf /srv"` is denied by `Deny "rm *"` and needs confirmation by
   the hard blacklist and the red risk rating.
   `git` is the exception: it normally does something else, and a rule such
   as `git pull *` does not tell that an option or a setting makes it start
   a program. So a program that git starts needs its own Allow rule;
   without one the call needs `Confirm` (`FILTER_PARSE_AMBIGUOUS`, which
   also holds when another program runs that git call). `submodule foreach`
   and `bisect run` are treated the same, since a rule for the subcommand
   (`git submodule *`) does not name the command either.
   The same holds for the command of `find -exec` (`-execdir`, `-ok`,
   `-okdir`) and for a program that an option of `ssh` starts on the local
   side (`ProxyCommand`, `LocalCommand`, `KnownHostsCommand`,
   `XAuthLocation`): `find /srv *` reads as a search and `ssh host *` as
   access to that host. The command `ssh` runs on the remote host stays
   covered by the rule of the call, since running it is what `ssh` is for.
   `mosh` is read the same way: `--ssh` and `--client` start a program on the
   local side, and with `--local` everything runs there.
   A command that is both needs its own rule. `find -delete` starts no
   program and is unchanged. For `ssh`, another configuration file (`-F`) and
   a library (`-I`, `PKCS11Provider`, `SecurityKeyProvider`) cannot be
   checked from the command line, so they need `Confirm` under every rule.
4. A plainly readable command line gets no `Confirm` floor of its own, so
   `watch df -h` and `ssh host uptime` stay `AutoExec` under `Allow "*"`. At
   least `Confirm` is required where the command cannot be read for sure: an
   unknown option or an expansion in an option word, commands from stdin or a
   file (`… | ssh host`, `… | su -`, `… | sudo -i`, `at`, `parallel` without
   arguments), keys sent to a session (`tmux send-keys`, `screen -X stuff`),
   text read by other rules (`cmd /C`, PowerShell, AppleScript, Lua, R, awk
   programs that start commands) and `-EncodedCommand`. The encoded code is
   decoded where possible, so a Deny rule still applies to it.
5. Each level of nesting counts towards the existing depth limit; beyond it
   the result is `Deny`, as for nested substitutions. Commands that another
   reading of the same call reaches by itself are evaluated once, so the
   readings of an option with an expansion cannot multiply the work.
6. A test fails when a program in the risk classifier's list of programs that
   pass their arguments to a shell is neither a shell, a pass-through
   wrapper, `eval` nor read by `command_runners`.

## Consequences

- `find … -exec ls {} +` asks under `Allow "find *"` until a rule for `ls`
  exists. A read-only list of programs that would run without one was not
  added: which program is harmless depends on its arguments.
- Deny rules and the hard blacklist apply to the command these programs run,
  also nested (`watch "ssh host 'su -c …'"`), and the risk rating is that of
  the bare command.
- The command line of a remote shell (`ssh`) is read with POSIX shell rules;
  a different login shell on the server may read it differently.
- Programs not in the lists are not unwrapped. New ones are added to
  `command_runners` or the pass-through tables; what a program reads from
  stdin, a file or its configuration is not checked, the call only needs
  `Confirm` where this module knows it does so.
