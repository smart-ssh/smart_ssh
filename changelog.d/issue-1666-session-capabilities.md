### Fixed
- Servers that refuse a shell or exec channel no longer cause a reconnect loop; files still work over SFTP, and a server offering no usable channel fails to connect with a clear message.
