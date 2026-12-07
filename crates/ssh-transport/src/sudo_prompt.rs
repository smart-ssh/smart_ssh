//! Issue #1191: the sudo password path of the elevated file browser. The
//! exec channel runs `sudo -S -k -p '<marker>' …`; the password is written
//! only after the marker appeared on stderr, and a second marker (sudo asks
//! again) means the password was wrong.

use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use russh::client::Msg;
use russh::{Channel, ChannelMsg};
use ssh_manager_core::ssh::{SshError, SudoPromptError, TaskSpawner};
use ssh_manager_core::sync::lock_tolerating_poison;
use tokio::io::{duplex, split, AsyncReadExt, AsyncWriteExt, DuplexStream};

/// stderr of the prompt phase is only kept for the marker search and the
/// error message, never longer than this.
const MAX_STDERR: usize = 8 * 1024;
/// The SSH extended-data type of stderr.
const STDERR_EXT: u32 = 1;

/// Accumulates stderr and looks for the prompt marker (it can be split
/// across chunks).
pub(crate) struct StderrWatch {
    marker: String,
    buf: String,
}

impl StderrWatch {
    pub(crate) fn new(marker: &str) -> Self {
        Self {
            marker: marker.to_string(),
            buf: String::new(),
        }
    }

    /// Adds `data`; true once the marker is in the buffer.
    pub(crate) fn push(&mut self, data: &[u8]) -> bool {
        self.buf.push_str(&String::from_utf8_lossy(data));
        if self.buf.len() > MAX_STDERR {
            let mut cut = self.buf.len() - MAX_STDERR;
            while !self.buf.is_char_boundary(cut) {
                cut += 1;
            }
            self.buf.drain(..cut);
        }
        self.buf.contains(&self.marker)
    }

    /// Where `needle` starts in what was seen so far.
    fn position(&self, needle: &str) -> Option<usize> {
        self.buf.find(needle)
    }

    /// Forgets what was seen so far (after the password was sent).
    pub(crate) fn reset(&mut self) {
        self.buf.clear();
    }

    /// First meaningful stderr line without the marker, shortened.
    fn first_line(&self) -> String {
        self.buf
            .replace(&self.marker, "")
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("")
            .chars()
            .take(200)
            .collect()
    }

    fn denial(&self) -> Option<String> {
        let lower = self.buf.to_lowercase();
        (lower.contains("not allowed") || lower.contains("may not run")).then(|| self.first_line())
    }
}

/// Reads channel messages until the marker is on stderr. sudo exiting first
/// (or the channel ending, or the timeout) is an error; nothing was written.
pub(crate) async fn wait_for_marker(
    channel: &mut Channel<Msg>,
    watch: &mut StderrWatch,
    timeout: Duration,
) -> Result<(), SudoPromptError> {
    let wait = async {
        loop {
            match channel.wait().await {
                Some(ChannelMsg::ExtendedData { data, ext }) if ext == STDERR_EXT => {
                    if watch.push(&data) {
                        return Ok(());
                    }
                }
                Some(
                    ChannelMsg::ExitStatus { .. }
                    | ChannelMsg::Eof
                    | ChannelMsg::Close
                    | ChannelMsg::ExitSignal { .. },
                )
                | None => {
                    return Err(match watch.denial() {
                        Some(line) => SudoPromptError::NotAllowed(line),
                        None => SudoPromptError::Failed(SshError::ChannelError(format!(
                            "sudo ended before asking for the password: {}",
                            watch.first_line()
                        ))),
                    });
                }
                Some(_) => {}
            }
        }
    };
    tokio::time::timeout(timeout, wait)
        .await
        .map_err(|_| SudoPromptError::NoPrompt)?
}

/// Spec 0018, Abschnitt 5: the stored sudo password for an AI command
/// `sudo -S -p '<marker>' -v && printf '%s\n' '<done>' >&2 && sudo -n …`,
/// written at most once while the channel is drained
/// (`crate::transport::drain_channel_cancellable`). Only `sudo -v` runs
/// before `<done>`, so a marker seen before `<done>` is sudo's own prompt.
/// Once `<done>` is on stderr the started command runs, and the password is
/// never written, whatever comes next.
pub(crate) struct PasswordFeed {
    watch: StderrWatch,
    done: String,
    line: zeroize::Zeroizing<Vec<u8>>,
    pub(crate) deadline: tokio::time::Instant,
}

/// What a channel message means for a pending [`PasswordFeed`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FeedStep {
    Wait,
    /// The marker is on stderr, `<done>` and stdout are not.
    Write,
    /// sudo did not ask (`<done>` or stdout came first, or the command
    /// ended): close stdin without writing.
    CloseStdin,
}

impl PasswordFeed {
    pub(crate) fn new(
        marker: &str,
        done: &str,
        password: &secrecy::SecretString,
        timeout: Duration,
    ) -> Self {
        let secret = secrecy::ExposeSecret::expose_secret(password).as_bytes();
        let mut line = zeroize::Zeroizing::new(Vec::with_capacity(secret.len() + 1));
        line.extend_from_slice(secret);
        line.push(b'\n');
        Self {
            watch: StderrWatch::new(marker),
            done: done.to_string(),
            line,
            deadline: tokio::time::Instant::now() + timeout,
        }
    }

    pub(crate) fn step(&mut self, msg: &ChannelMsg) -> FeedStep {
        match msg {
            ChannelMsg::ExtendedData { data, ext } if *ext == STDERR_EXT => {
                self.watch.push(data);
                let prompt = self.watch.position(&self.watch.marker);
                let done = self.watch.position(&self.done);
                // Once `<done>` was printed, the started command runs and
                // could read stdin: never write after it.
                match (prompt, done) {
                    (_, Some(_)) => FeedStep::CloseStdin,
                    (Some(_), None) => FeedStep::Write,
                    (None, None) => FeedStep::Wait,
                }
            }
            ChannelMsg::Data { .. }
            | ChannelMsg::Eof
            | ChannelMsg::Close
            | ChannelMsg::ExitStatus { .. }
            | ChannelMsg::ExitSignal { .. } => FeedStep::CloseStdin,
            _ => FeedStep::Wait,
        }
    }

    /// The password line; the feed is used up.
    pub(crate) fn into_line(mut self) -> Vec<u8> {
        std::mem::take(&mut *self.line)
    }
}

#[derive(Default)]
struct BridgeState {
    wrong_password: bool,
    not_allowed: Option<String>,
    last_line: String,
}

/// What the bridge saw on stderr after the password was written.
pub(crate) struct BridgeHandle(Arc<StdMutex<BridgeState>>);

impl BridgeHandle {
    /// The reason sudo refused, if stderr showed one.
    pub(crate) fn failure(&self) -> Option<SudoPromptError> {
        let st = lock_tolerating_poison(&self.0);
        if st.wrong_password {
            Some(SudoPromptError::WrongPassword)
        } else {
            st.not_allowed.clone().map(SudoPromptError::NotAllowed)
        }
    }
}

/// After the password was sent: pumps stdout/stdin between the channel and
/// the returned stream (the SFTP protocol) and keeps watching stderr. A
/// second marker means a wrong password: the channel is closed at once.
pub(crate) fn bridge(
    mut channel: Channel<Msg>,
    mut watch: StderrWatch,
    spawner: Option<&TaskSpawner>,
) -> (DuplexStream, BridgeHandle) {
    let (ours, theirs) = duplex(256 * 1024);
    let state = Arc::new(StdMutex::new(BridgeState::default()));
    let task_state = state.clone();
    let (mut rd, mut wr) = split(theirs);
    let fut = async move {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            tokio::select! {
                msg = channel.wait() => match msg {
                    Some(ChannelMsg::Data { data }) => {
                        if wr.write_all(&data).await.is_err() {
                            break;
                        }
                    }
                    Some(ChannelMsg::ExtendedData { data, ext }) if ext == STDERR_EXT => {
                        let again = watch.push(&data);
                        let mut st = lock_tolerating_poison(&task_state);
                        if again {
                            st.wrong_password = true;
                        }
                        if let Some(line) = watch.denial() {
                            st.not_allowed = Some(line);
                        }
                        st.last_line = watch.first_line();
                        drop(st);
                        if again {
                            break;
                        }
                    }
                    Some(ChannelMsg::Eof | ChannelMsg::Close | ChannelMsg::ExitStatus { .. }
                        | ChannelMsg::ExitSignal { .. }) | None => break,
                    Some(_) => {}
                },
                n = rd.read(&mut buf) => match n {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if channel.data_bytes(buf[..n].to_vec()).await.is_err() {
                            break;
                        }
                    }
                },
            }
        }
        let _ = wr.shutdown().await;
        let _ = channel.close().await;
    };
    crate::sftp_tap::spawn_pump(spawner, "sudo-sftp-bridge", fut);
    (ours, BridgeHandle(state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_split_across_chunks_is_found() {
        let mut w = StderrWatch::new("smart-ssh-sudo-abc:");
        assert!(!w.push(b"smart-ssh-su"));
        assert!(w.push(b"do-abc:"));
    }

    fn stderr(data: &'static [u8]) -> ChannelMsg {
        ChannelMsg::ExtendedData {
            data: bytes::Bytes::from_static(data),
            ext: STDERR_EXT,
        }
    }

    fn feed() -> PasswordFeed {
        let password = secrecy::SecretString::from("pw".to_string());
        PasswordFeed::new(
            "smart-ssh-sudo-abc:",
            "smart-ssh-sudo-def:",
            &password,
            Duration::from_secs(1),
        )
    }

    #[test]
    fn feed_writes_only_after_the_marker_on_stderr() {
        let mut f = feed();
        assert_eq!(f.step(&stderr(b"[lecture]\n")), FeedStep::Wait);
        assert_eq!(f.step(&stderr(b"smart-ssh-su")), FeedStep::Wait);
        assert_eq!(f.step(&stderr(b"do-abc:")), FeedStep::Write);
        assert_eq!(f.into_line(), b"pw\n");
    }

    #[test]
    fn feed_closes_stdin_when_sudo_does_not_ask() {
        let mut f = feed();
        let stdout = ChannelMsg::Data {
            data: bytes::Bytes::from_static(b"smart-ssh-sudo-abc:"),
        };
        assert_eq!(f.step(&stdout), FeedStep::CloseStdin);
        let mut f = feed();
        assert_eq!(
            f.step(&ChannelMsg::ExitStatus { exit_status: 0 }),
            FeedStep::CloseStdin
        );
    }

    #[test]
    fn feed_ignores_a_marker_after_done() {
        let mut f = feed();
        assert_eq!(
            f.step(&stderr(b"smart-ssh-sudo-def:\n")),
            FeedStep::CloseStdin
        );
        // Both in one chunk, in either order: `<done>` wins.
        let mut f = feed();
        assert_eq!(
            f.step(&stderr(b"smart-ssh-sudo-def:\nsmart-ssh-sudo-abc:")),
            FeedStep::CloseStdin
        );
        let mut f = feed();
        assert_eq!(
            f.step(&stderr(b"smart-ssh-sudo-abc:smart-ssh-sudo-def:\n")),
            FeedStep::CloseStdin
        );
    }

    #[test]
    fn denial_is_recognised_and_marker_stripped() {
        let mut w = StderrWatch::new("m-1:");
        w.push(b"sudo: alice is not allowed to run sudo on h.\n");
        assert!(w.denial().unwrap().contains("not allowed"));
    }
}
