# ADR 0170 — Parent chain check for the data directory override

## Status

Accepted · Issue: #1750 · Spec 0115

## Context

Whoever can rename a directory above the pointer file or the data directory can substitute their own content below it, although both pass their own permission checks.

## Decision

- On Linux and macOS the path is walked one component at a time (like `realpath`). Checked are the resolved chain and every directory, with its own ancestors, that holds a symbolic link on the way: whoever can write there can repoint the link. A followed link must itself be owned by the current user or root: a link left by another user in a sticky directory could be repointed by its owner after the check. The walk handles `..` like `realpath` (it backs out of the resolved directory, not the written one), and the app then uses the **resolved** path (no links, no `..`) as data directory and opens the pointer file by it, so nothing that the check skipped is consulted again.
- An ancestor must be owned by the current user or root and must not be world-writable; group-writable and sticky-less directories are refused. The sticky bit (`/tmp`) is accepted for an ancestor owned by the user or root only.
- Exception: a root-owned ancestor that is group-writable only by the platform administrator group (gid 0; on macOS also `admin`, gid 80) is trusted, because members of that group are administrators and stock macOS ships `/Applications` as `root:admin 0775`. Without it a pointer file next to the `.app` would never work there. A user-owned group-writable directory (such as a 0775 home) stays refused.
- Windows walks the path the same way (component by component, `..` backs out of the resolved folder, a reparse point is resolved with `read_link` and the components of its target are queued and walked too, so links nested in it are recorded; the `\\?\` prefix of a disk path is trimmed again; a reparse point without a path target, such as a cloud placeholder, cannot be resolved and is refused). Each folder of the chain, and each folder holding a reparse point with its ancestors, gets the leaf DACL rule's owner check and broad-principal list, but with a narrower set of rights: delete (self or children), write DACL, write owner, generic write/all. Create-file/create-folder rights are not counted, because Windows has no sticky bit and stock `C:\` grants them to Users without letting them touch existing entries; inherit-only entries are skipped because they do not apply to the folder itself (the child's own DACL, which is checked next, shows what it inherited). The data directory and pointer file keep the unchanged, stricter leaf rule. A followed link must be owned by the current user or a system principal (its owner could re-create it). Folders of the resolved chain are opened with `FILE_FLAG_OPEN_REPARSE_POINT` and a reparse point there (swapped in after the walk) is refused. A path component (of the input or of a link target) ending in a space or a dot is refused, because Win32 normalisation would open a different folder than the verbatim path the app uses afterwards. Failing to open or read any ACL refuses.

## Consequences

- A data directory under a shared writable folder (`/srv/open` with 0777) is refused with the offending folder named.
- Per-user groups with umask 002 make a 0775 home directory refuse an override below it; the user tightens it with `chmod`.

## Windows hardening (issue #2127)

All refusals below are decided by pure functions (`data_dir_trust/rules.rs`; the reserved name rule is `crates/core/src/windows_names.rs`) that run on every host; the Windows code only feeds them what it read.

- **Unknown ACE types.** An ACE type is `Allow` (0, 5, 9, 11: evaluated), non-granting (deny, audit, alarm, mandatory label, resource attribute, scoped policy, process trust label, access filter: skipped) or unknown (the reserved compound allow type 4 and anything above 21). An unknown one refuses, because it may grant anything.
- **Named principals.** On a chain folder, an allow ACE that would refuse a broad principal also refuses when its SID is neither the current user, Administrators, SYSTEM nor TrustedInstaller. The decision is by rights only; group membership is not resolved (much more code for a defence-in-depth check). The stock `C:\`, `C:\Users`, profile and `C:\Program Files` DACLs only grant such rights to trusted principals or through inherit-only entries, which stay skipped. The leaf rule is unchanged for named principals.
- **Leaf write attributes.** `FILE_WRITE_ATTRIBUTES` for a broad principal counts as a write right on the data directory and the pointer file.
- **Names and targets.** Reserved DOS device names (with extension or trailing spaces), any component with `:` (NTFS streams, `::$INDEX_ALLOCATION`), a `\\.\` prefix and a drive-relative link target (`C:foo`, which depends on a per-process current folder) are refused.
- **Drive aliases.** Every DOS device a prefix goes through (`C:`, `\\?\C:`, `\\?\Volume{GUID}`, any other plain non-UNC `\\?\` name) is looked up with `QueryDosDevice`; only a target that is exactly a volume device (`\Device\HarddiskVolumeN`) is a local volume, so an alias to a folder of a volume is refused too. `subst` and mapped network drives are refused rather than resolved, because the alias is per logon session. The decision is on the kind of the prefix, not on a list of spellings: only a drive, a verbatim drive, a plain verbatim name (letters, digits, `_`, `-`, `{`, `}`) and a UNC share (`\\server\share`, `\\?\UNC\server\share`) are accepted, and every other kind is refused (any two-separator prefix followed by `?` that is not exactly `\\?\`, the device namespace in any separator mix, a drive-relative or malformed drive, an incomplete share).
- **Create-before-check.** The deepest existing folder of a missing data directory path is resolved and judged, with its ancestors, before anything is created; the missing folders are created under that resolved path. On Unix a `..` after a missing folder is refused. On Windows the path is made absolute first, which folds every `..` lexically, so the same path is judged and created; the refusal in the code is only a safeguard. The whole chain is checked again after creation.
