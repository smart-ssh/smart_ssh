//! Waiting for the server's reply to a channel request (shell, exec, SFTP
//! subsystem) and replaying what arrived before it (issue #1767).

use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::time::Duration;

use async_trait::async_trait;
use russh::client::Msg;
use russh::{Channel, ChannelMsg};

/// How long a server may take to answer a shell, exec or SFTP subsystem
/// request before the call fails with `SshError::Timeout`.
pub(crate) const REQUEST_REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// Outcome of waiting for the server's reply to a channel request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RequestReply {
    Accepted,
    Refused,
    /// `Close`/`Eof` or the end of the channel came before any reply.
    Closed,
    /// No reply within the time limit.
    TimedOut,
}

/// Source of channel messages for [`wait_for_request_reply`]; a seam so the
/// reply handling is testable without a server.
#[async_trait]
pub(crate) trait ReplySource: Send {
    async fn next_msg(&mut self) -> Option<ChannelMsg>;
}

#[async_trait]
impl ReplySource for Channel<Msg> {
    async fn next_msg(&mut self) -> Option<ChannelMsg> {
        self.wait().await
    }
}

/// Waits up to `timeout` for `Success`/`Failure` to a request sent with
/// `want_reply` (`None` = channel gone). Output and exit messages that a
/// server sends before its reply are returned in arrival order, so the
/// consumer can replay them once the request was accepted; window
/// adjustments and the like are dropped.
pub(crate) async fn wait_for_request_reply(
    source: &mut impl ReplySource,
    timeout: Duration,
) -> (RequestReply, VecDeque<ChannelMsg>) {
    let mut early = VecDeque::new();
    let wait = async {
        loop {
            match source.next_msg().await {
                Some(ChannelMsg::Success) => return RequestReply::Accepted,
                Some(ChannelMsg::Failure) => return RequestReply::Refused,
                Some(ChannelMsg::Close | ChannelMsg::Eof) | None => return RequestReply::Closed,
                Some(
                    msg @ (ChannelMsg::Data { .. }
                    | ChannelMsg::ExtendedData { .. }
                    | ChannelMsg::ExitStatus { .. }
                    | ChannelMsg::ExitSignal { .. }),
                ) => early.push_back(msg),
                Some(_) => continue,
            }
        }
    };
    let reply = tokio::time::timeout(timeout, wait)
        .await
        .unwrap_or(RequestReply::TimedOut);
    (reply, early)
}

/// A channel whose first messages are the ones that arrived before the
/// request reply. Everything else is the plain channel (`Deref`).
pub(crate) struct ReplayChannel {
    channel: Channel<Msg>,
    early: VecDeque<ChannelMsg>,
}

impl ReplayChannel {
    pub(crate) fn new(channel: Channel<Msg>, early: VecDeque<ChannelMsg>) -> Self {
        Self { channel, early }
    }

    /// Like `Channel::wait`, but hands out the early messages first.
    pub(crate) async fn wait(&mut self) -> Option<ChannelMsg> {
        match self.early.pop_front() {
            Some(msg) => Some(msg),
            None => self.channel.wait().await,
        }
    }

    /// The channel as a byte stream for the SFTP protocol. The server speaks
    /// only after the client's INIT, so early messages are dropped here.
    pub(crate) fn into_stream(self) -> russh::ChannelStream<Msg> {
        self.channel.into_stream()
    }
}

impl Deref for ReplayChannel {
    type Target = Channel<Msg>;
    fn deref(&self) -> &Self::Target {
        &self.channel
    }
}

impl DerefMut for ReplayChannel {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.channel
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
    }

    /// Never answers.
    struct Silent;
    #[async_trait]
    impl ReplySource for Silent {
        async fn next_msg(&mut self) -> Option<ChannelMsg> {
            std::future::pending().await
        }
    }

    async fn reply_to(msgs: Vec<Option<ChannelMsg>>) -> (RequestReply, VecDeque<ChannelMsg>) {
        wait_for_request_reply(&mut Scripted(msgs.into()), REQUEST_REPLY_TIMEOUT).await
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
    async fn test_close_eof_or_end_before_reply_is_closed() {
        for m in [Some(ChannelMsg::Close), Some(ChannelMsg::Eof), None] {
            assert_eq!(reply_to(vec![m]).await.0, RequestReply::Closed);
        }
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
    async fn test_failure_or_close_after_buffered_data_still_refuses_or_closes() {
        assert_eq!(
            reply_to(vec![Some(data(b"x")), Some(ChannelMsg::Failure)])
                .await
                .0,
            RequestReply::Refused
        );
        assert_eq!(
            reply_to(vec![Some(data(b"x")), Some(ChannelMsg::Close)])
                .await
                .0,
            RequestReply::Closed
        );
    }

    #[tokio::test(start_paused = true)]
    async fn test_no_reply_within_the_limit_times_out() {
        let (r, _) = wait_for_request_reply(&mut Silent, REQUEST_REPLY_TIMEOUT).await;
        assert_eq!(r, RequestReply::TimedOut);
    }
}
