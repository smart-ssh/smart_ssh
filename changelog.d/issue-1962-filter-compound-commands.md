### Security
- Deny rules and the hard blacklist now also apply to commands that follow shell keywords such as `if`, `while` or `case`, sit inside groups and function bodies, or follow a leading redirection. Commands over 2 KB are not read this way and always need confirmation.
