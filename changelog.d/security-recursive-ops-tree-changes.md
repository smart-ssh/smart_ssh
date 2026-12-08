### Security
- Recursive delete, permission and owner changes in the file browser stop when a
  folder in the tree is replaced by a link while they run, instead of following it.
  With elevated rights, they run on the server as one command when the server's
  tools are known to walk the tree safely; the transfer list shows that they are
  running there.
