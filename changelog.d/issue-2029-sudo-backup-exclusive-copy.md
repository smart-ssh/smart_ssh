### Security
- The backup made before a sudo file write is now created exclusively, so it is never written through a file or link already present on the server. It keeps mode, owner and times.
