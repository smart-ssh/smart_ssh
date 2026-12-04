### Security
- Deny rules, the hard blacklist and the risk rating now also see the command
  behind quoted variable assignments and further option forms of `env` and `sudo`.
- A command name that contains `=` without being a variable assignment now
  always needs confirmation.
