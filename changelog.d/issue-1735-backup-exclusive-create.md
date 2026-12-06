### Fixed
- The safety backup made before a confirmed remote file write no longer overwrites or deletes an existing file (or follows a symlink) at the backup name; the write fails instead.
