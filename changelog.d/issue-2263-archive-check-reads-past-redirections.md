### Fixed
- Packing a credential directory (for example `~/.ssh`) with `tar` or `gtar` is now also noticed when a shell redirection stands next to the directory.
- A command that mentions `sftp-server` and is too nested or ambiguous to check is now rated as high risk, not only confirmed.
