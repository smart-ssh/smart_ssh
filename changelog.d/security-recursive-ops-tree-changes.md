### Security
- Recursive delete, permission and owner changes in the file browser stop when a
  folder in the tree is replaced by a link while they run, instead of following it.
  With elevated rights, they run on the server as one command where the server's
  tools are known to be safe (GNU coreutils, BSD/macOS); otherwise the checked
  steps run. The transfer list shows that they are running there.

### Fixed
- The "folder changed while the action ran" message is shown in your language.
