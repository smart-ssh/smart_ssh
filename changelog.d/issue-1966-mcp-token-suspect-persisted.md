### Security
- The MCP server no longer starts with an access token that may have been captured after a failed start, not even after restarting the app; on Windows it also binds its port exclusively.
