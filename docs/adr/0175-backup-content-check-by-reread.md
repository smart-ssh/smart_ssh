# ADR 0175 — Backup before an AI file write: check the content by re-reading the path

## Status

Accepted · Issue: #1790 · Spec 0020 §4.2.4

## Context

The backup of a file the AI is about to overwrite is copied in chunks. If the file is replaced or rewritten meanwhile, the backup would not hold what the write then overwrites. Reading all chunks through one open SFTP handle makes them come from one file, but on a real SFTP server the handle keeps serving the old (unlinked) file, its `fstat` never changes, and SFTP has no inode identity. Comparing size, modification time, mode and owner of the handle and of the path catches a swap only if one of them differs; a same-user `mv` of a file with the same mode and the same second, or a same-size rewrite within the same second, goes unnoticed.

## Decision

- After the copy, `path` is read again by path, with the same size bound and probe byte as the copy, and its SHA-256 is compared with that of the copied bytes. A mismatch fails the copy ("changed while it was being backed up"); a failing re-read fails it too. In both cases nothing is written and the partial backup is removed. A mismatch is reported with its own error code `SSH_SFTP_BACKUP_CHANGED` (translated, without file content); a failing re-read shows that read error, except a permission error (on any chunk or the probe byte), which is reported as `SSH_SFTP_BACKUP_CHANGED` ("could not be checked") and cannot start the sudo fallback, because the file could be read a moment before and the check cannot be completed. The hash comparison comes before the attribute check, and a permission error of the attribute check is reported the same way, so a mismatch already found is never replaced by it.
- The open handle and the attribute comparison stay: the handle makes every chunk come from one file, the attributes catch a change after the re-read has passed a part. The decisive check is the content. The modification time is compared to the second, as the server reports it; if the server reports none, only the size counts.
- One shared helper reads the next bounded chunk for the copy and the re-read.

## Consequences

- A change to the content that the re-read sees is detected, whatever attributes the new file has. A change that happens after the re-read has passed that part is detected only through the attributes (see below).
- A backup reads the file twice, so a large file takes about twice as long before the write. This applies to AI writes only, which already wait for a confirmation.
- The attribute check runs after the re-read, so it also catches a change to a part the re-read has already passed. That change is detected only if it alters size or modification time (mode or owner alone only with a held handle, which also compares them on the handle). The spec states this.
- A change after the last check and before the write is not detected; the spec states it.

- `SftpSession::open_read` has a default body (`Ok(None)`, "no held handle"), like `read_link` and `real_path`. This relaxes the ADR 0078 guardrail of "no default bodies" for these methods: a default body cannot reach the inner channel. The elevated-mode wrapper delegates `read_link` and `real_path` and deliberately keeps the default for `open_read`, so callers there fall back to the checked per-path reads.

## Alternatives considered

- Accept the limit and document it: small, but the AI could overwrite content that was never backed up without notice.
- Re-read only up to a size threshold: full detection only for small files and two behaviours to specify and keep in sync.
