### Security
- If the MCP server cannot start because another program holds its port, the token is renewed at once and again
  before the next successful start, it is shown only while the server runs, and the server does not start without a
  renewed token. The settings (and, at app start, the activity center) warn that this program could capture the token.
  This is a partial fix; an endpoint protected by the operating system is planned for a later version.
