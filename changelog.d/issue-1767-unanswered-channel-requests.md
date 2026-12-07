### Fixed
- A server that never answers a shell, command or file-transfer request no longer blocks the connection; it now fails with a timeout after 30 seconds.
