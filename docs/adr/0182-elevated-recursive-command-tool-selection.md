# ADR 0182 — Tool selection of the elevated recursive command

## Status

Accepted · Issue: #2012

## Context

The elevated recursive delete, mode and owner change run as one sudo command (Spec 0054, part 3) and only when the tools do not follow a link below the root. Which `rm`, `chmod` and `chown` ran depended on the search path of the caller or of sudo, and a numeric owner was read by BSD/macOS as a user or group name first.

## Decision

- The script sets its own `PATH` to `/usr/sbin:/usr/bin:/sbin:/bin`. The probes and the tool run in the same shell under the same sudo, so they see the same binaries. Cost: a tool installed elsewhere (for example a newer GNU build in `/usr/local/bin`) is not used and is not probed.
- BSD/macOS is recognised by the tool: `uname` names a BSD **and** the resolved tool lives in one of those directories. Otherwise the command exits with 70 and the checked steps run.
- A numeric owner is passed as `+N` to GNU chown. BSD/macOS accept the server-side run only when `id -u -- N` succeeds and prints exactly `N`; anything else (a user named like the number, an unknown uid, no answer) exits with 70.
- **Scope reduction:** a BSD/macOS chown that changes a group always takes the checked steps. There is no lookup that tells a group named like the number from the id on every BSD, so the server-side run is not offered there. The result is the same; only the single-command speed-up is lost on those servers.

## Consequences

### Security
- No search path the attacker or the sudoers configuration controls decides which tool runs; a failing lookup closes the server-side path instead of opening it.

### Follow-up
- The sudo write fallback of Spec 0020 still finds its tools through sudo's search path.
