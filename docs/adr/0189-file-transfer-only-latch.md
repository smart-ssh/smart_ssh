# 0189 – One latch per server enforces "File transfer only"

## Status

Accepted (issue #2337)

## Context

Saving "File transfer only" must stop command execution and the terminal of
open and connecting sessions, so that no request reaches the server after the
save has returned. Checking the capability before each request does not do
that: every check sits before an `await` that a save can overtake (waiting for
the transport lock, the channel open, a sudo prompt, a retry), and each new
request path has to remember it.

## Options

1. A check before every request, at every call site.
2. The save waits for the transport lock of every session.
3. A latch per server that the transport of every session passes.

## Decision

Option 3, as a wrapper around `SshTransport` (`app_logic::session::ExecLatch`),
applied by `SessionTransport` to every transport it holds and by the connect
and the reconnect to their probes. Option 1 keeps the gaps; option 2 lets a
server that does not answer block saving.

- A request is a future. Each poll holds the latch shared, closing takes it
  exclusively. A poll never blocks, so closing is immediate, and afterwards the
  future is dropped without another poll.
- A command already running is not dropped but cancelled, like "Cancel", so its
  channel is ended properly. The drain loop takes the cancel before anything
  else, so a waiting sudo prompt is no longer answered, and a password write
  that waits for the server's window is dropped. Until the latch closes the
  command is polled under it like a request, so closing cannot return in the
  middle of such a write. This does not hold once a cancel sender was dropped
  without a cancel: the drop is passed on to the transport (SSH cancels).
- The SSH transport closes every session channel that is dropped (an abandoned
  request, a dropped terminal); a command channel gets an interrupt signal
  first. A command channel already turned into the SFTP stream is only closed.
  Neither russh's channel nor dropping a request future does this by itself.
  The read side is dropped before the close is sent: russh's connection task
  waits on a full, unread channel and would take no further request.
- A channel open is issued by the caller's own polls, under the latch. Only an
  abandoned open is moved to a task, which waits for the confirmation and
  closes the channel.
- The SFTP subsystem and `disconnect` do not pass the latch.
- A latch never reopens. `SessionManager` hands out a new one for connects that
  start after the save; a connect takes it before it reads the profile, so the
  save either shows in that read or closes the latch.

## Consequences

- New request paths are covered without a check of their own. A new request
  method of `SshTransport` has to be forwarded through the latch by the wrapper.
- A request abandoned after it left may still have run; the error text says so.
- A message already queued for the connection when the latch closes is sent.
- russh queues a channel open and waits for its confirmation in one future. An
  open abandoned while the connection's queue had no room is queued afterwards
  by the task that finishes it. No exec, pty or shell request follows; the
  empty channel is closed once the server confirms it.
- A file channel already open over exec is not closed by the latch.
