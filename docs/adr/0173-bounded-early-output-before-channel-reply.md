# ADR 0173 — Early output before a channel request reply: bounded, shell and exec only

## Status

Accepted · Issue: #1767 · Spec 0005 §4.4, §7

## Context

A server may send output (or an exit status) before it answers a shell, exec or SFTP subsystem request. Waiting for the reply must not lose that output, must not wait forever, and must not let a hostile server fill client memory: russh refills the receive window when data arrives, not when it is consumed.

## Decision

- Each request waits at most 30 s for its reply (`SshError::Timeout`). The limit is per request, so the PTY request and the shell request of a terminal can take 60 s together. Opening the SFTP channel in app-logic is capped at 10 s on top (Spec 0057 §10).
- Output and exit messages that arrive before the reply of a shell or exec request are kept in arrival order and replayed after acceptance. The buffer holds at most 1 MiB and 1024 messages, shared by the PTY and the shell request. Anything beyond fails the request closed (`ChannelError`) and closes the channel.
- **Scope cut: the SFTP subsystem request has no buffer and no replay.** SFTP is request/response and a server speaks only after the client's INIT, so early output is not legitimate there; it is dropped. SFTP over exec (`sftp-server` started as a command) also drops early output: replaying text a login script printed would corrupt the packet framing, and the byte stream cannot tell it from protocol data.

## Consequences

- A terminal or command never loses output that raced the reply, up to the cap.
- A server that floods the channel before answering gets a clear error instead of unbounded memory use.
- A server that really sends something before its SFTP reply loses it; the SFTP protocol then fails at INIT as before.
