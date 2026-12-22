### Security
- On Linux, a data directory whose default ACL lets other users write new files (`other::` with write) is now refused at start; group write in it is reported like a group-writable directory.
