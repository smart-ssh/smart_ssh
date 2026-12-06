# ADR 0172 — Session capability probes: deliberate decisions

## Status

Accepted · Issue: #1666 · Spec 0057 §10

## Context

Some servers offer no shell, or no command execution, or no SFTP subsystem. The session has to find out at connect what the server offers, without hanging, and the probes it runs are fixed commands that no AI, user or server text can influence.

## Decision

- **Connect-time shell check.** Until now a refused exec meant "do not try the shell either". Exec = false is also what a server that only offers SFTP looks like, so a shell is asked once (opened and dropped) only when neither exec nor SFTP works; the connect fails with `SERVER_NO_USABLE_CHANNEL` if that is refused as well. Refusing the shell *or its PTY* (`PermitTTY no`) counts as refused; the transport reports both as `ShellUnavailable`. The check opens a real shell, so a `ForceCommand` or the login hooks of the server (profile scripts, `pam_exec`) run once during connect; this is accepted because the check happens only for servers that offer neither exec nor SFTP, where the shell is the only remaining channel.
- **Probe errors.** A refused exec request or a probe that runs into the 10 s limit turns exec off and stops the probing (one time limit, not one per probe). Any other error says nothing about exec and keeps it on. `uname -a` that exits 0 with empty stdout turns exec off (a command swallowed by a forced command); empty stdout with a non-zero exit does not (a restricted shell, or `cmd` on the local pseudo-server under Windows).
- **A shell that ends at once.** A terminal that ends within 5 s of its opening, before any input, is a refused shell and not a lost connection — if the transport does not also report the loss of the connection. The loss signal may trail the end of the shell, so the check waits a 300 ms grace for it. A transport that cannot report loss counts as alive.
- **Where the exec fallback of SFTP lives.** The connect and the reconnect open, all through the one bounded opener in `sftp_open.rs` (`Fallback::{SubsystemOnly, OverExec}`, 10 s limit), the normal SFTP channel (subsystem, else `sftp-server` over exec at the probed path, no elevation). The lazy open that serves AI file actions (`ensure_sftp_open`) uses the subsystem only, so an AI action never starts a process on the server. Hence a reconnect re-opens SFTP at once instead of lazily. The exec call sites are two files in the exec guard allowlist: the probes (`capability_probes.rs`, which keeps its exec wrapper private and offers fixed-purpose probes) and the SFTP opener (`sftp_open.rs`).

## Consequences

- A server with `PermitTTY no` and nothing else is recognised at connect instead of opening a terminal that never works.
- A reconnect costs one more channel open before it reports success (bounded by 10 s).
- Elevated file access needs exec (`sftp_elevation_allowed` is false without it).
