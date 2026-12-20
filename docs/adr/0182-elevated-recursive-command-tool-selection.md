# ADR 0182 — Tool selection of the elevated recursive command

## Status

Accepted · Issue: #2012

## Context

The elevated recursive delete, mode and owner change run as one sudo command (Spec 0054, part 3) and only when the tools do not follow a link below the root. Which `rm`, `chmod` and `chown` ran depended on the search path of the caller or of sudo, and a numeric owner was read by BSD/macOS as a user or group name first.

## Decision

- The script sets its own `PATH` to `/usr/sbin:/usr/bin:/sbin:/bin`. The probes and the tool run in the same shell under the same sudo, so they see the same binaries. Cost: a tool installed elsewhere (for example a newer GNU build in `/usr/local/bin`) is not used and is not probed.
- BSD/macOS is recognised by the tool: `uname` names a BSD **and** the resolved tool lives in one of those directories. Otherwise the command exits with 70 and the checked steps run.
- A numeric owner is passed as `+N` to GNU chown. A BSD/macOS chown with an owner or a group always exits with 70 and takes the checked steps.
- **Scope reduction:** BSD/macOS reads a number as a name first. A shell-side check (`id -u -- N`) uses a different lookup than `chown` itself, so it can pass while `chown` still reads the number as a name (a check-to-use gap), and there is no lookup for a group that works on every BSD. The result is the same; only the single-command speed-up is lost on those servers.

## Consequences

### Security
- No search path the attacker or the sudoers configuration controls decides which tool runs; a failing lookup closes the server-side path instead of opening it.

### Follow-up
- The sudo write fallback of Spec 0020 still finds its tools through sudo's search path.
