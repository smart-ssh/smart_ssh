### Fixed
- Deny rules, the hard blacklist and the risk rating now also see the command
  behind every `sudo` or `doas` option that takes a value.
- The same holds when an option value or a leading variable assignment
  contains quoted spaces.
