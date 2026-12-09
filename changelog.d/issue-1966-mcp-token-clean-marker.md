### Security
- The MCP server no longer starts with an access token that may have been captured after a failed start, not even after restarting the app or losing the settings file; on Windows it also binds its port exclusively.
- Existing installations renew their MCP access token once on the first start after the update, so MCP clients need the new token once.
