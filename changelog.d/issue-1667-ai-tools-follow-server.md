### Changed
- The AI and MCP clients now only get the tools a server allows: no command tool on a server that does not run commands, no file tools on a server without file access. Such actions are refused at once with a clear message.
