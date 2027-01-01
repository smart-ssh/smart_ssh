# 0196 – Replacing a file on upload only when the new content is complete

## Status

Accepted

## Context

A confirmed overwrite emptied the target with the first part of the upload. A
stopped or failed upload lost the old content (issue #2275). The four cases the
upload distinguishes are described in Spec 0054, part 3.

## Decisions

- **One place decides.** `app_logic::sftp_ops::replace` picks between exchange,
  writing in place and refusal; upload, folder upload and preview use it.
- **The confirmation carries what was shown** (resolved file, owner, group,
  mode, "written in place"). The upload refuses if the path leads elsewhere,
  the attributes changed, or if writing in
  place became necessary without having been announced. A bare "overwrite:
  yes" would not be bound to what the user saw.
- **The preview probes.** Whether a temporary file can be created and can keep
  owner and group is only known by trying, so on the normal channel the preview
  creates an empty private file and removes it. Guessing from mode bits would
  miss ACLs, read-only mounts and server policies. No probe with elevated
  rights: there is no writing in place to announce.
- **The temporary file is removed also with elevated rights.** Its name is
  random, so a swapped folder cannot turn the removal against another file.
  New files an elevated upload created under their own name still stay.
- **Owner and group are tried on a file of their own**, so the file that gets
  the content never had another owner. They are applied with the permissions
  after the content, without set-uid and set-gid. If neither file reports an owner or
  group, they count as unchanged.
- **Link targets have their own lookup** (`resolve_link_target`), so the local
  pseudo-server can resolve links without changing what `real_path` means for
  its folder checks.
- **A target that is gone at upload time is created exclusively**, and one
  that vanishes during the upload is filled by a rename that never replaces
  (`rename_new`).
- **A leftover file is a field of the error** (`leftover_path`), not part of
  its text, so the interface can show it with hidden characters spelled out.

## Consequences

- Hard links, access control lists and extended attributes of the old file are
  not carried over.
- The preview briefly changes the folder's modification time.
- Without `posix-rename@openssh.com` there is a moment in which the target does
  not exist, as for renaming.
