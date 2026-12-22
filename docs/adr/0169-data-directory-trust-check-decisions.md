# ADR 0169 — Data directory trust check: deliberate decisions

## Status

Accepted · Issues: #1749, #1805 · Follow-up of #1717 (PR #1734) · Spec 0115

## Context

A data directory override (and the pointer file that names it) holds everything of an instance: database, host keys, settings, key wrapping file. It only takes effect when other local accounts cannot place or change it. The trust check in `crates/persistence-sqlite/src/data_dir_trust.rs` refuses an override that others can modify, and never falls back to another directory. Five choices the spec leaves open were made on purpose and are recorded here.

## Decision

### 1. An Administrators-owned data directory is accepted on Windows

The owner must be the current user, or Administrators, SYSTEM or TrustedInstaller. There is no check of whether the current user is a member of Administrators.

- Rationale: an elevated process creates files owned by Administrators, and those principals can rewrite any ACL anyway, so an Administrators owner adds no attack surface beyond what an administrator already has. The DACL check (no write/modify/delete/ownership rights for Everyone, Authenticated Users, Users, Guests, Anonymous) still applies.
- Rejected: requiring group membership of the current user. It would refuse a legitimate directory created from an elevated shell and needs a token group lookup that can fail in more ways. It would not stop an administrator, who can take ownership regardless.
- Rejected: accepting only the current user as owner. It breaks the elevated-install case with no gain in protection.

### 2. A symlinked data directory is followed and the target is checked

The data directory is resolved through symbolic links; ownership and permissions are checked on the target. The pointer file itself must not be a symbolic link and must be a regular file.

- Rationale: users commonly place data on another volume via a link; the target is what holds the data and what another account would have to change. A link in the directory path does not widen access when the target passes the check. The pointer file is a single small file the app reads before anything else, so a link there would let whoever controls the link target redirect the instance.
- Rejected: refusing symlinked data directories. It breaks a common setup without making anything safer, since the target is checked anyway.
- Rejected: checking only the link. Link permissions say nothing about who can change the data.

### 3. Deny ACEs are ignored on Windows

Only access-allowed entries (plain, callback and object variants) count; deny and audit entries are skipped.

- Rationale: a deny entry can only remove access, so ignoring it can only make the check stricter, never weaker. Evaluating it would need a full effective-rights computation (ordering, inheritance, token groups) that is easy to get wrong in the permissive direction.
- Consequence: a directory protected only by a deny entry for a broad group, with a matching allow entry, is refused although effectively unwritable. The user can fix the ACL; the refusal is the safe side.
- Rejected: computing effective access (e.g. via `AccessCheck`). More code and more failure modes in a security check for no safety gain.

### 4. Refusal reasons are English strings

The reasons carried by `DataDirError` are plain English text, not translation keys.

- Rationale: `persistence-sqlite` has no language input, and the existing `DataDirError` reasons are English already. The startup error window is localised (English and German), but only its frame; the reason text inside stays English.
- Consequence: a refusal shows an English reason inside a localised dialog. Refusals are not logged, because the data directory is resolved before logging is initialised.
- Rejected: stable codes with English and German texts in `data_dir_error_messages`, so the reason could be localised in the UI layer. It would need a code set kept in sync with the check; it can be done later without changing the decisions above.

### 5. Linux ACL check: what it covers (issue #1805)

The Linux check reads `system.posix_acl_access` (for the data directory itself also `system.posix_acl_default`, which new files inherit; and, only where the access read returns `ENOTSUP`, `system.nfs4_acl`, see below) and refuses any named user or group entry with effective write permission, including one that names the current user or root.

- The default ACL of the data directory itself is read with the same error mapping (no NFSv4 fallback: NFSv4 has no separate default ACL). Named user and group entries are judged like in the access ACL. Its base entries are judged too, unlike in the access ACL where they mirror the mode bits: in a default ACL they replace the umask for everything created inside, so an `other::` entry with write is refused, and a `group::` entry with write that the mask (if any) does not cut back counts as group-writable (the existing notice). ACL entries on content already inside the directory (e.g. inherited onto `logs/`) are not judged; `setfacl -R -b <dir>` removes them. Default ACLs of ancestors and of the pointer file are not evaluated: they only affect new entries in those folders, not the app's data.
- Not evaluated: sticky ancestors (accepted by mode regardless of who may write, so their ACL is skipped too). macOS extended ACLs are not evaluated either. NFSv4 ACLs are evaluated (issue #1926) only where the POSIX ACL read returns `ENOTSUP`: `system.nfs4_acl` is parsed and an ALLOW entry with a write-class right (including DELETE of the object itself, as the Windows check refuses, ADR 0170) for a principal other than `OWNER@` is refused; `ENODATA`/`ENOTSUP` there mean no ACL, any other error or an unparsable value refuses. Refusing every ACL beyond the mode-equivalent was rejected, because NFS servers return an ACL for every object and most NFS home directories would be refused.
- Fail closed: `ENODATA` and `ENOTSUP` mean "no ACL"; any other read error (`EIO`, `EACCES`, …) and an unparsable value refuse, naming the object.
- Rejected: exempting entries that name the current user or root. It needs a name lookup that can fail, and the entry is easily replaced by a plain mode bit if it is wanted.

## Consequences

- Decisions 1–4 are justified by "no weaker than what the same principal can do anyway" or err on the strict side; decision 5 records what the Linux ACL check covers and what it leaves out. This does not make the whole check strict: Spec 0115 §4.1 documents known limits (a group-writable directory is accepted on Unix; on Windows only the broad groups listed in Spec 0115 §4.1 are checked).
- Changing any of these five points loosens or changes the trust boundary and needs a new ADR that supersedes this one.
