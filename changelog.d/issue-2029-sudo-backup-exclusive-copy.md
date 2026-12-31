### Security
- The backup made before a sudo file write is now created exclusively, never through an existing file or link, and keeps mode, owner and modification time.
- That backup, and with it the write, now fails for a file with an access control list the copy could not keep (macOS, BSD, Linux with a `cp` that cannot copy the list).
