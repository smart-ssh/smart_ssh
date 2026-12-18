### Fixed
- The stored sudo password's cleanup no longer depends on the login shell's start-up files: cached sudo credentials are always dropped and the command's exit code is kept.
