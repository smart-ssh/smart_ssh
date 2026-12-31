//! Waiting for the server's reply to a channel request (shell, exec, SFTP
//! subsystem) and replaying what arrived before it (issue #1767).

use crate::channel_guard::CloseOnDrop;
use std::collections::VecDeque;
use std::time::Duration;

use async_trait::async_trait;
use russh::client::Msg;
use russh::{Channel, ChannelMsg};
use ssh_manager_core::ssh::SshError;

/// How long a server may take to answer a shell, exec or SFTP subsystem
/// request before the call fails with `SshError::Timeout`. The limit applies
/// per request (the PTY and the shell request of `open_shell` each get it)
/// and also holds when the server sends output or `Eof` without replying.
pub(crate) const REQUEST_REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// Most bytes of early output kept while waiting for a reply. russh refills
/// the receive window when data arrives, not when it is consumed, so without
/// a cap a hostile server could fill client memory until the time limit.
pub(crate) const EARLY_MAX_BYTES: usize = 1024 * 1024;
/// Most early messages kept while waiting for a reply (bounds the per-message
/// overhead of many tiny messages).
pub(crate) const EARLY_MAX_MESSAGES: usize = 1024;

/// Outcome of waiting for the server's reply to a channel request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RequestReply {
    Accepted,
    Refused,
    /// Refused, but output or an exit message arrived first: the command may
    /// have run, so only an exec caller that cares tells it from `Refused`.
    RefusedAfterOutput,
    /// `Close` or the end of the channel came before any reply. (`Eof` alone
    /// is not final: a server may send output and `Eof` and answer later.)
    Closed,
    /// No reply within the time limit.
    TimedOut,
    /// The server sent more output before its reply than [`EarlyOutput`]
    /// holds; the request fails closed.
    Overflow,
}

/// Source of channel messages for [`wait_for_request_reply`] and the channel
/// that [`require_accepted`] closes; a seam so the reply handling is testable
/// without a server.
#[async_trait]
pub(crate) trait ReplySource: Send {
    async fn next_msg(&mut self) -> Option<ChannelMsg>;
    /// Best effort: the channel is useless after a failed request either way.
    async fn close_channel(&mut self);
}

#[async_trait]
impl ReplySource for Channel<Msg> {
    async fn next_msg(&mut self) -> Option<ChannelMsg> {
        self.wait().await
    }

    async fn close_channel(&mut self) {
        let _ = self.close().await;
    }
}

/// Output, exit messages and `Eof` a server sent before its reply, in arrival
/// order, with a cap on bytes and message count.
#[derive(Debug)]
pub(crate) struct EarlyOutput {
    msgs: VecDeque<ChannelMsg>,
    bytes: usize,
    max_bytes: usize,
    max_msgs: usize,
}

impl EarlyOutput {
    pub(crate) fn new() -> Self {
        Self::with_limits(EARLY_MAX_BYTES, EARLY_MAX_MESSAGES)
    }

    fn with_limits(max_bytes: usize, max_msgs: usize) -> Self {
        Self {
            msgs: VecDeque::new(),
            bytes: 0,
            max_bytes,
            max_msgs,
        }
    }

    /// Keeps `msg`; `false` if that would exceed a cap (nothing is kept then).
    fn push(&mut self, msg: ChannelMsg) -> bool {
        let len = match &msg {
            ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => data.len(),
            // The server controls these strings (up to a packet each).
            ChannelMsg::ExitSignal {
                signal_name,
                error_message,
                lang_tag,
                ..
            } => {
                let custom = match signal_name {
                    russh::Sig::Custom(name) => name.len(),
                    _ => 0,
                };
                error_message.len() + lang_tag.len() + custom
            }
            _ => 0,
        };
        if self.msgs.len() >= self.max_msgs || self.bytes.saturating_add(len) > self.max_bytes {
            return false;
        }
        self.bytes += len;
        self.msgs.push_back(msg);
        true
    }
}

/// Waits up to `timeout` for `Success`/`Failure` to a request sent with
/// `want_reply` (`None` = channel gone). `Eof` does not end the wait: the
/// server may still answer, so only `Close`, the end of the channel or the
/// timeout do (a server that sends `Eof` and then nothing is held no longer
/// than `timeout`). With `early`, output, exit messages and `Eof` that a
/// server sends before its reply are collected in arrival
/// order, so the consumer can replay them once the request was accepted;
/// more than the buffer holds ends the wait with `Overflow`. Without `early`
/// (SFTP subsystem: the server speaks only after the client's INIT) they are
/// dropped. Window adjustments and the like are always dropped. A refusal after
/// data, extended data, an exit status or an exit signal is
/// [`RequestReply::RefusedAfterOutput`] (kept or dropped alike).
pub(crate) async fn wait_for_request_reply(
    source: &mut impl ReplySource,
    timeout: Duration,
    mut early: Option<&mut EarlyOutput>,
) -> RequestReply {
    let wait = async {
        // Anything the server sent before its reply, kept or dropped: a
        // refusal after it no longer proves that no command ran.
        let mut seen_output = false;
        loop {
            match source.next_msg().await {
                Some(ChannelMsg::Success) => return RequestReply::Accepted,
                Some(ChannelMsg::Failure) => {
                    return if seen_output {
                        RequestReply::RefusedAfterOutput
                    } else {
                        RequestReply::Refused
                    };
                }
                Some(ChannelMsg::Close) | None => return RequestReply::Closed,
                Some(
                    msg @ (ChannelMsg::Data { .. }
                    | ChannelMsg::ExtendedData { .. }
                    | ChannelMsg::ExitStatus { .. }
                    | ChannelMsg::ExitSignal { .. }
                    | ChannelMsg::Eof),
                ) => {
                    seen_output |= !matches!(msg, ChannelMsg::Eof);
                    if let Some(buf) = early.as_deref_mut() {
                        if !buf.push(msg) {
                            return RequestReply::Overflow;
                        }
                    }
                }
                Some(_) => continue,
            }
        }
    };
    tokio::time::timeout(timeout, wait)
        .await
        .unwrap_or(RequestReply::TimedOut)
}

/// The server sent more output before answering a channel request than the
/// early-output buffer holds (issue #1767).
pub(crate) fn early_overflow_error() -> SshError {
    SshError::ChannelError(
        "Der Server hat vor seiner Antwort zu viel Ausgabe gesendet (The server sent too much output before answering the request)"
            .to_string(),
    )
}

/// Names of the requests for the "connection closed during the …" error of
/// [`require_accepted`]; the PTY, shell and exec sites pass the one for their
/// request. The SFTP open builds its own `Closed` error (see
/// [`require_accepted_or`]).
pub(crate) const REQUEST_PTY: &str = "Terminal-Anfrage (PTY)";
pub(crate) const REQUEST_SHELL: &str = "Shell-Anfrage";
pub(crate) const REQUEST_EXEC: &str = "Exec-Anfrage";

/// Turns the outcome of [`wait_for_request_reply`] into a result and closes
/// `channel` for every outcome except `Accepted` (the single place that
/// decides this). `refused` is the error for a refusal; `request` names the
/// request in the "connection closed during the …" error (e.g. "Shell-Anfrage").
pub(crate) async fn require_accepted(
    reply: RequestReply,
    channel: &mut impl ReplySource,
    refused: SshError,
    request: &str,
) -> Result<(), SshError> {
    let closed = SshError::SessionClosed(format!("Verbindung während der {request} geschlossen"));
    require_accepted_or(reply, channel, refused, closed).await
}

/// Like [`require_accepted`], with the error for `Closed` given directly, for
/// a caller that tells the cases apart (the SFTP open: channel closed by the
/// server vs. session gone).
pub(crate) async fn require_accepted_or(
    reply: RequestReply,
    channel: &mut impl ReplySource,
    refused: SshError,
    closed: SshError,
) -> Result<(), SshError> {
    let err = match reply {
        RequestReply::Accepted => return Ok(()),
        RequestReply::Refused | RequestReply::RefusedAfterOutput => refused,
        RequestReply::Closed => closed,
        RequestReply::TimedOut => SshError::Timeout,
        RequestReply::Overflow => early_overflow_error(),
    };
    channel.close_channel().await;
    Err(err)
}

/// A channel whose first messages are the ones that arrived before the
/// request reply. Only the methods its callers need are forwarded, so no
/// caller can reach the inner `wait()` and skip the buffered messages.
pub(crate) struct ReplayChannel {
    /// Closed on the server when this is dropped (issue #2337).
    channel: CloseOnDrop,
    early: VecDeque<ChannelMsg>,
}

impl ReplayChannel {
    pub(crate) fn new(channel: CloseOnDrop, early: EarlyOutput) -> Self {
        Self {
            channel,
            early: early.msgs,
        }
    }

    /// See [`CloseOnDrop::end`].
    pub(crate) async fn end(self) {
        self.channel.end().await;
    }

    /// [`Self::end`] without the interrupt signal of a command channel, for a
    /// stop that is not a cancel (the output cap).
    pub(crate) async fn end_without_interrupt(mut self) {
        self.channel.interrupt_on_close(false);
        self.channel.end().await;
    }

    /// Like `Channel::wait`, but hands out the early messages first.
    pub(crate) async fn wait(&mut self) -> Option<ChannelMsg> {
        match self.early.pop_front() {
            Some(msg) => Some(msg),
            None => self.channel.wait().await,
        }
    }

    /// The channel as a byte stream for the SFTP protocol. Early messages are
    /// dropped here: SFTP is a request/response protocol, so a well-behaved
    /// server sends nothing before the client's INIT, and replaying output a
    /// shell or `sftp-server` command printed first would corrupt the packet
    /// framing. (The SFTP subsystem path does not even collect them.)
    pub(crate) fn into_stream(self) -> russh::ChannelStream<Msg> {
        // The stream closes the channel on drop by itself.
        CloseOnDrop::into_inner(self.channel).into_stream()
    }

    pub(crate) async fn data_bytes(
        &self,
        data: impl Into<bytes::Bytes>,
    ) -> Result<(), russh::Error> {
        self.channel.data_bytes(data).await
    }

    pub(crate) async fn window_change(
        &self,
        col_width: u32,
        row_height: u32,
        pix_width: u32,
        pix_height: u32,
    ) -> Result<(), russh::Error> {
        self.channel
            .window_change(col_width, row_height, pix_width, pix_height)
            .await
    }

    pub(crate) async fn eof(&self) -> Result<(), russh::Error> {
        self.channel.eof().await
    }

    pub(crate) async fn close(&self) -> Result<(), russh::Error> {
        self.channel.close().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scripted(VecDeque<Option<ChannelMsg>>);
    #[async_trait]
    impl ReplySource for Scripted {
        async fn next_msg(&mut self) -> Option<ChannelMsg> {
            self.0.pop_front().flatten()
        }
        async fn close_channel(&mut self) {}
    }

    /// Counts how often the channel was closed.
    #[derive(Default)]
    struct CloseCounter(usize);
    #[async_trait]
    impl ReplySource for CloseCounter {
        async fn next_msg(&mut self) -> Option<ChannelMsg> {
            None
        }
        async fn close_channel(&mut self) {
            self.0 += 1;
        }
    }

    /// Never answers.
    struct Silent;
    #[async_trait]
    impl ReplySource for Silent {
        async fn next_msg(&mut self) -> Option<ChannelMsg> {
            std::future::pending().await
        }
        async fn close_channel(&mut self) {}
    }

    /// One `Eof`, then nothing.
    struct EofThenSilent(bool);
    #[async_trait]
    impl ReplySource for EofThenSilent {
        async fn next_msg(&mut self) -> Option<ChannelMsg> {
            if std::mem::take(&mut self.0) {
                return Some(ChannelMsg::Eof);
            }
            std::future::pending().await
        }
        async fn close_channel(&mut self) {}
    }

    async fn reply_to(msgs: Vec<Option<ChannelMsg>>) -> (RequestReply, VecDeque<ChannelMsg>) {
        let mut early = EarlyOutput::new();
        let r = wait_for_request_reply(
            &mut Scripted(msgs.into()),
            REQUEST_REPLY_TIMEOUT,
            Some(&mut early),
        )
        .await;
        (r, early.msgs)
    }

    fn data(b: &[u8]) -> ChannelMsg {
        ChannelMsg::Data {
            data: russh::CryptoVec::from_slice(b).to_vec().into(),
        }
    }

    #[tokio::test]
    async fn test_failure_reply_is_refused() {
        let (r, _) = reply_to(vec![Some(ChannelMsg::Failure)]).await;
        assert_eq!(r, RequestReply::Refused);
    }

    #[tokio::test]
    async fn test_success_reply_after_unrelated_messages_is_accepted() {
        let (r, early) = reply_to(vec![
            Some(ChannelMsg::WindowAdjusted { new_size: 1 }),
            Some(ChannelMsg::Success),
        ])
        .await;
        assert_eq!(r, RequestReply::Accepted);
        assert!(early.is_empty());
    }

    #[tokio::test]
    async fn test_close_or_end_before_reply_is_closed() {
        for msgs in [
            vec![Some(ChannelMsg::Close)],
            vec![None],
            vec![Some(ChannelMsg::Eof), Some(ChannelMsg::Close)],
            vec![Some(ChannelMsg::Eof), None],
        ] {
            assert_eq!(reply_to(msgs).await.0, RequestReply::Closed);
        }
    }

    #[tokio::test]
    async fn test_output_then_eof_then_success_is_replayed_and_accepted() {
        let (r, early) = reply_to(vec![
            Some(data(b"hi")),
            Some(ChannelMsg::Eof),
            Some(ChannelMsg::Success),
        ])
        .await;
        assert_eq!(r, RequestReply::Accepted);
        let early: Vec<_> = early.into_iter().collect();
        assert_eq!(early.len(), 2);
        assert!(matches!(&early[0], ChannelMsg::Data { data } if &data[..] == b"hi"));
        assert!(matches!(early[1], ChannelMsg::Eof));
    }

    #[tokio::test(start_paused = true)]
    async fn test_eof_then_silence_times_out() {
        let mut src = EofThenSilent(true);
        let r = wait_for_request_reply(&mut src, REQUEST_REPLY_TIMEOUT, None).await;
        assert_eq!(r, RequestReply::TimedOut);
        let mut early = EarlyOutput::new();
        let mut src = EofThenSilent(true);
        let r = wait_for_request_reply(&mut src, REQUEST_REPLY_TIMEOUT, Some(&mut early)).await;
        assert_eq!(r, RequestReply::TimedOut);
    }

    #[tokio::test]
    async fn test_output_and_exit_before_reply_are_buffered_in_order() {
        let (r, early) = reply_to(vec![
            Some(data(b"hi")),
            Some(ChannelMsg::ExitStatus { exit_status: 3 }),
            Some(ChannelMsg::Success),
        ])
        .await;
        assert_eq!(r, RequestReply::Accepted);
        let early: Vec<_> = early.into_iter().collect();
        assert_eq!(early.len(), 2);
        assert!(matches!(&early[0], ChannelMsg::Data { data } if &data[..] == b"hi"));
        assert!(matches!(
            early[1],
            ChannelMsg::ExitStatus { exit_status: 3 }
        ));
    }

    #[tokio::test]
    async fn test_failure_after_buffered_output_is_told_from_a_bare_refusal() {
        // Issue #2329: only a refusal with nothing before it proves that no
        // command ran.
        assert_eq!(
            reply_to(vec![Some(ChannelMsg::Failure)]).await.0,
            RequestReply::Refused
        );
        assert_eq!(
            reply_to(vec![Some(ChannelMsg::Eof), Some(ChannelMsg::Failure)])
                .await
                .0,
            RequestReply::Refused
        );
        for first in [
            data(b"x"),
            ChannelMsg::ExtendedData {
                data: b"x".to_vec().into(),
                ext: 1,
            },
            ChannelMsg::ExitStatus { exit_status: 1 },
            ChannelMsg::ExitSignal {
                signal_name: russh::Sig::KILL,
                core_dumped: false,
                error_message: String::new(),
                lang_tag: String::new(),
            },
        ] {
            assert_eq!(
                reply_to(vec![Some(first), Some(ChannelMsg::Failure)])
                    .await
                    .0,
                RequestReply::RefusedAfterOutput
            );
        }
    }

    #[tokio::test]
    async fn test_close_after_buffered_data_still_closes() {
        assert_eq!(
            reply_to(vec![Some(data(b"x")), Some(ChannelMsg::Close)])
                .await
                .0,
            RequestReply::Closed
        );
    }

    #[tokio::test(start_paused = true)]
    async fn test_no_reply_within_the_limit_times_out() {
        let r = wait_for_request_reply(&mut Silent, REQUEST_REPLY_TIMEOUT, None).await;
        assert_eq!(r, RequestReply::TimedOut);
    }

    #[tokio::test]
    async fn test_early_output_over_the_byte_cap_overflows() {
        let chunk = vec![b'x'; EARLY_MAX_BYTES / 2];
        let (r, early) = reply_to(vec![
            Some(data(&chunk)),
            Some(data(&chunk)),
            Some(data(b"y")),
            Some(ChannelMsg::Success),
        ])
        .await;
        assert_eq!(r, RequestReply::Overflow);
        assert_eq!(early.len(), 2);
    }

    #[tokio::test]
    async fn test_exit_signal_text_counts_toward_the_byte_cap() {
        let big = || ChannelMsg::ExitSignal {
            signal_name: russh::Sig::Custom("x".repeat(10)),
            core_dumped: false,
            error_message: "e".repeat(EARLY_MAX_BYTES / 2),
            lang_tag: String::new(),
        };
        let (r, early) = reply_to(vec![Some(big()), Some(big()), Some(ChannelMsg::Success)]).await;
        assert_eq!(r, RequestReply::Overflow);
        assert_eq!(early.len(), 1);
    }

    #[tokio::test]
    async fn test_early_output_over_the_message_cap_overflows() {
        let mut msgs: Vec<_> = (0..=EARLY_MAX_MESSAGES).map(|_| Some(data(b"."))).collect();
        msgs.push(Some(ChannelMsg::Success));
        let (r, early) = reply_to(msgs).await;
        assert_eq!(r, RequestReply::Overflow);
        assert_eq!(early.len(), EARLY_MAX_MESSAGES);
    }

    #[tokio::test]
    async fn test_early_output_at_the_cap_is_kept() {
        let mut early = EarlyOutput::with_limits(4, 2);
        let mut src = Scripted(
            vec![
                Some(data(b"ab")),
                Some(data(b"cd")),
                Some(ChannelMsg::Success),
            ]
            .into(),
        );
        let r = wait_for_request_reply(&mut src, REQUEST_REPLY_TIMEOUT, Some(&mut early)).await;
        assert_eq!(r, RequestReply::Accepted);
        assert_eq!(early.msgs.len(), 2);
    }

    #[tokio::test]
    async fn test_without_buffer_early_output_is_dropped_not_overflowing() {
        let mut msgs: Vec<_> = (0..=EARLY_MAX_MESSAGES).map(|_| Some(data(b"."))).collect();
        msgs.push(Some(ChannelMsg::Success));
        let r =
            wait_for_request_reply(&mut Scripted(msgs.into()), REQUEST_REPLY_TIMEOUT, None).await;
        assert_eq!(r, RequestReply::Accepted);
    }

    #[tokio::test]
    async fn test_require_accepted_keeps_channel_open_when_accepted() {
        let mut ch = CloseCounter::default();
        let r = require_accepted(RequestReply::Accepted, &mut ch, SshError::Timeout, "Shell").await;
        assert!(r.is_ok());
        assert_eq!(ch.0, 0);
    }

    #[tokio::test]
    async fn test_closed_message_for_each_request_is_pinned() {
        for (request, expected) in [
            (
                REQUEST_PTY,
                "Verbindung während der Terminal-Anfrage (PTY) geschlossen",
            ),
            (
                REQUEST_SHELL,
                "Verbindung während der Shell-Anfrage geschlossen",
            ),
            (
                REQUEST_EXEC,
                "Verbindung während der Exec-Anfrage geschlossen",
            ),
        ] {
            let err = require_accepted(
                RequestReply::Closed,
                &mut CloseCounter::default(),
                SshError::Timeout,
                request,
            )
            .await
            .unwrap_err();
            assert_eq!(
                err.to_string(),
                SshError::SessionClosed(expected.into()).to_string()
            );
        }
    }

    #[tokio::test]
    async fn test_require_accepted_closes_channel_and_maps_error_for_every_failure() {
        let refused = || SshError::ShellUnavailable("refused".into());
        let cases = [
            (RequestReply::Refused, "SSH_SHELL_UNAVAILABLE"),
            (RequestReply::Closed, "SSH_SESSION_CLOSED"),
            (RequestReply::TimedOut, "SSH_TIMEOUT"),
            (RequestReply::Overflow, "SSH_CHANNEL_ERROR"),
        ];
        for (reply, code) in cases {
            let mut ch = CloseCounter::default();
            let err = require_accepted(reply, &mut ch, refused(), "Terminal-Anfrage (PTY)")
                .await
                .unwrap_err();
            assert_eq!(err.code(), code);
            if let SshError::SessionClosed(m) = &err {
                assert_eq!(
                    m,
                    "Verbindung während der Terminal-Anfrage (PTY) geschlossen"
                );
            }
            assert_eq!(ch.0, 1, "channel not closed for {code}");
        }
    }

    #[tokio::test]
    async fn test_require_accepted_or_uses_given_closed_error_and_closes_channel() {
        let cases = [
            (RequestReply::Refused, "SSH_CHANNEL_ERROR"),
            (RequestReply::Closed, "SSH_SESSION_CLOSED"),
            (RequestReply::TimedOut, "SSH_TIMEOUT"),
            (RequestReply::Overflow, "SSH_CHANNEL_ERROR"),
        ];
        for (reply, code) in cases {
            let mut ch = CloseCounter::default();
            let err = require_accepted_or(
                reply,
                &mut ch,
                SshError::SftpUnavailable("refused".into()),
                SshError::SessionClosed("closed".into()),
            )
            .await
            .unwrap_err();
            assert_eq!(err.code(), code);
            assert_eq!(ch.0, 1, "channel not closed for {code}");
        }
        let mut ch = CloseCounter::default();
        require_accepted_or(
            RequestReply::Accepted,
            &mut ch,
            SshError::Timeout,
            SshError::Timeout,
        )
        .await
        .unwrap();
        assert_eq!(ch.0, 0);
    }
}
