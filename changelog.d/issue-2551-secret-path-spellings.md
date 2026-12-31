### Security
- Reading a credential file now asks for confirmation also when the output target or the folder is
  written in a short or roundabout form, such as `~-/config` or `/dev/./stdout`.
- Command lines handed to other programs, such as further shells, `sg` or `docker-compose`, are
  checked for credential files too; a bare `sftp-server` word behind them asks for confirmation.
