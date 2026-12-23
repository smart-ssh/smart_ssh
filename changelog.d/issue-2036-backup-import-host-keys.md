### Fixed
- Importing a backup now replaces the trusted host keys together with the rest of the data, so an interrupted import never leaves a mix of old and new keys, and the imported keys apply without a restart.
- If the trusted host keys cannot be reloaded after an import, the app asks you to restart and refuses server connections, the connection test, exports, safety backups and starting another import until then.
