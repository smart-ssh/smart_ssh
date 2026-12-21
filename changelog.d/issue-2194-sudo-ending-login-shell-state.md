### Fixed
- The stored sudo password's cleanup no longer depends on the login shell's start-up files: cached sudo credentials are always dropped and the command's exit code is kept.
- A command with `$'…'` or `$"…"` quoting, or a parameter expansion such as `${a:-b}`, no longer gets the stored sudo password fed; it asks for the password itself or fails.
