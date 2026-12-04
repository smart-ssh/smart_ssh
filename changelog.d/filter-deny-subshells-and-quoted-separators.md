### Security
- Deny rules and the built-in blacklist now also apply to the commands inside
  a subshell or a `{ ...; }` group, and are checked more thoroughly in
  commands that cannot be fully analysed or exceed the length limit.
