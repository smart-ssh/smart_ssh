# ADR 0194 — Attributes of the sudo backup copy

## Status

Accepted

## Context

The privileged backup copy is created exclusively with a redirect (issue #2029),
so `cp -p` no longer creates it and its attributes have to be applied
separately. Content and attributes must come from one file, and the copy must
not grant more access than its source. Access control lists cannot be read or
written with POSIX tools.

## Decision

- The source is opened once; content, owner, group, mode and modification time
  are taken from that descriptor.
- Linux with GNU `cp`: `cp --attributes-only --preserve=mode` between the two
  descriptors sets mode and access control list.
- BSD and macOS have no such way from a descriptor. A source with an access
  control list fails the backup, and with it the write.
- Other Linux userlands (`BusyBox`) use `chmod`. The list is lost there, as with
  their `cp -p`.
- Extended attributes are not copied. The access time is not promised.

## Consequences

- On BSD and macOS a file with an access control list cannot be written through
  the sudo fallback. The list is looked up by name, so a name swapped away and
  back during the lookup is not noticed.
- On `BusyBox` systems with access control lists the group bits of the backup
  are the list's mask and can grant the owning group more than the source did.
  Refusing or clearing the group bits would need a way to see the list, which
  that userland does not offer.
