# ADR 0175 — Backup before an AI file write: check the content by re-reading the path

## Status

Accepted · Issue: #1790 · Spec 0020 §4.2.4

## Context

The backup of a file the AI is about to overwrite is copied in chunks. If the file is replaced or rewritten meanwhile, the backup would not hold what the write then overwrites. Reading all chunks through one open SFTP handle makes them come from one file, but on a real SFTP server the handle keeps serving the old (unlinked) file, its `fstat` never changes, and SFTP has no inode identity. Comparing size, modification time, mode and owner of the handle and of the path catches a swap only if one of them differs; a same-user `mv` of a file with the same mode and the same second, or a same-size rewrite within the same second, goes unnoticed.

## Decision

- After the copy, `path` is read again by path, with the same size bound and probe byte as the copy, and its SHA-256 is compared with that of the copied bytes. A mismatch fails the copy ("changed while it was being backed up"); a failing re-read fails it too. Either way nothing is written, the partial backup is removed, and the chat error names the cause without file content (own error variant and code `SSH_SFTP_BACKUP_CHANGED`, translated).
- The open handle and the attribute comparison stay: the handle makes every chunk come from one file, the attributes give an early, cheap failure. The decisive check is the content.
- One shared helper reads the next bounded chunk for the copy and the re-read.

## Consequences

- Any change during the copy is detected, whatever attributes the new file has.
- A backup reads the file twice, so a large file takes about twice as long before the write. This applies to AI writes only, which already wait for a confirmation.
- The attribute check runs after the re-read, so it also catches a change to a part the re-read has already passed. That change is detected only if it alters size or modification time (mode or owner alone only with a held handle, which also compares them on the handle). The spec states this.
- A change after the last check and before the write is not detected; the spec states it.

## Alternatives considered

- Accept the limit and document it: small, but the AI could overwrite content that was never backed up without notice.
- Re-read only up to a size threshold: full detection only for small files and two behaviours to specify and keep in sync.
