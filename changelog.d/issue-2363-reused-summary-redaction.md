### Fixed
- Stored conversation summaries and earlier file, server-text and system-info entries are checked against all known secrets again before they are sent to the AI provider, including secrets that contain `&`, `<` or `>`.
