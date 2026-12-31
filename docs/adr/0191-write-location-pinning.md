# ADR 0191 — Pinning the location of an approved file write

## Status

Accepted

## Context

The base check of an approved AI file write (issue #2110) compared content or
size and modification time of whatever the path resolved to. A link swapped
between proposal and approval could lead the write to another file with the
same content, or create a new file elsewhere.

## Decision

- The location is resolved by the app with `lstat`/`readlink` per component,
  the same way on every server. Server-side `realpath` is not used: only some
  servers resolve links, and two methods could disagree about one path.
- It is recorded with the proposal and compared before every step that writes.
  An existing file is still written through the reviewed path, so links behave
  as before; over SFTP an absent file is created at the resolved location.
- With sudo an absent file is created under the approved file name below the
  resolved folders, never under another name: root must not create a file the
  user was not shown. A link at that name, also one that was there at the
  proposal, is refused. Where a location was recorded, the path handed to root
  has to equal it; only without one are unresolvable folders left to root.
- A location that cannot be resolved at the proposal is not compared, and the
  write counts as not verified.
- With sudo an absent file is created by a `set -C` redirection. A temporary
  sibling plus `ln` would give an all-or-nothing file but needs hard links, a
  clean-up of its own and a check against a directory at the name.

## Consequences

- One `lstat` per path component at the proposal and at each check.
- Creating a new root-owned file needs `sh` in a restricted sudoers rule, as
  the privileged backup already does; a write error can leave a partial file.
- The comparison and the write stay separate requests: an entry swapped after
  the last location check is not seen, nor is content changed after the backup
  read (on the sudo path the privileged copy), which is several round trips
  before the replacement. The new content is uploaded before that copy.
- An absent target behind a link at its own name cannot be created with sudo;
  the link's target has to be proposed directly.
