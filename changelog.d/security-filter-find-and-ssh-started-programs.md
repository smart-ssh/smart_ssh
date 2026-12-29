### Security
- Rules such as `find /srv *` or `ssh host *` no longer cover a program started by `find -exec`
  or an ssh option such as `ProxyCommand`; such commands ask unless that program has its own rule.
