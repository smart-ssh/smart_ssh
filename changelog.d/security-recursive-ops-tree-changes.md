### Security
- Recursive delete, permission and owner changes in the file browser stop when a
  folder in the tree is replaced by a link while they run, instead of following it.
  With elevated rights, they run on the server as one command; the transfer list
  shows that they are running there.

### Changed
- With elevated rights, changing permissions recursively keeps the execute
  permission of files that already have it, for the classes that can read them.
