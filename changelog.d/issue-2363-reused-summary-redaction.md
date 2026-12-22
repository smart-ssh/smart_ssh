### Fixed
- A stored conversation summary is checked against all known secrets again before it is sent to the AI provider, including secrets that contain `&`, `<` or `>`.
