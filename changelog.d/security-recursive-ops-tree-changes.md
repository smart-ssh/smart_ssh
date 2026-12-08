### Security
- Recursive delete, permission and owner changes in the file browser stop when a
  folder in the tree is replaced by a link while they run, instead of following it.
  With elevated rights, recursive delete and owner changes run on the server as one
  command; the transfer list shows that they are running there.
