# ADR 0183 — Elevated recursive operations: pinning the folders above the selected entry

## Status

Accepted · Issue: #2011

## Context

Over the elevated channel, delete, chmod and chown act on a path chosen while a dialog was open. A folder above the selected entry that is replaced by a link in between would lead the action elsewhere. The issue asks to pin the parent, to refuse a link where only a single entry is changed, and to decide what to do about a folder another user renames onto the selected name inside the same parent.

## Decisions

- **Pinned on every elevated branch.** The folder walk (`InsideRoot::new`), a single file and a non-recursive chmod/chown (`pin_parent`) all require the server's canonical path of the root (or of the parent) to be the selected path. Without a canonical answer, every folder from `/` down is looked at with `lstat` and must be a folder and no link; the pin never falls back to checking only the root and below. The server-side command enters the parent (delete) or the root (chmod/chown) with `cd -P` and compares the physical path; a mismatch has its own exit code (72) and ends the operation with `SSH_SFTP_TREE_CHANGED`, while the other refusals (71, 70) still continue with the checked steps, which pin the same folders.
- **A different canonical answer later is a change.** In a walk, `InsideRoot::check` ends with the tree-changed error when the canonical path differs from the pinned one, instead of asking `lstat` below the root, which would accept a replaced folder above it that resolves to a plain folder. The same holds when the request stops being answered during the run. If it never was answered, each check walks the `lstat` chain from `/` again, not only from the root.
- **Relative selections are made absolute first.** In the home folder the selected entries are `.`-relative (`./name`, `name`). Before the pin, `absolute_selected` appends the path to the path of `.` once (the canonical one, or plain `REALPATH` when the server lacks the link-resolving extension; the `lstat` chain from `/` then verifies the folders above). A server that cannot answer at all stops the action with the tree-changed error. The result goes to the server-side command and to the checked steps alike. A relative selection made only of `.` parts names the home folder itself and is refused with the same error (delete, chmod and chown alike): no elevated action targets the home folder, and a delete of it as root would be the worst case of a mistaken selection.
- **Elevated only.** The new refusals (canonical root, link as a single chmod/chown entry, parent pin) apply to the elevated channel, as the issue scopes them (`SftpSession::runs_elevated`). The normal channel keeps its behaviour, covered by a test.
- **Non-recursive delete follows nothing.** The issue lists a delete of a single entry that became a link. `SSH_FXP_REMOVE` and `rm` unlink the link itself and never its target, so no link check is added; the pinned parent is what matters there.
- **Same-parent rename: documented, not detected.** Recording the device and inode at selection needs them in the listing; SFTP directory entries carry neither. The remaining window is described in Spec 0054 and in section 6 of the threat model: someone with write access to the parent can rename another folder onto the selected name before the action starts, and the action then runs on that folder.

## Consequences

- Every elevated delete, chmod and chown costs one more request (the canonical path) or one `lstat` per level above the root.
- A server that cannot answer `lstat` for a folder above the root (an unusual permission setup) stops the elevated action with an error instead of changing anything.
