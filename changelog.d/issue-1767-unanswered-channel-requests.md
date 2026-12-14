### Fixed
- A server that never answers a shell or command request no longer blocks the connection; the request now fails with a timeout after 30 seconds. Opening the file channel keeps its shorter limit.
