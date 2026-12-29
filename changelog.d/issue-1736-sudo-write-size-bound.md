### Fixed
- A confirmed file write that falls back to sudo now fails, leaving the file untouched, when the file is larger than its reported size, instead of backing it up without a limit.
