//! Issue #1191: the sudo password path of the elevated file browser. The
//! exec channel runs `sudo -S -k -p '<marker>' …`; the password is written
//! only after the marker is the whole last line of stderr, and a second
//! marker (sudo asks again) means the password was wrong.

use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use crate::request_reply::ReplayChannel;
use russh::ChannelMsg;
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

    /// Adds `data`; true once the marker is the whole last line of stderr
    /// (the buffer ends with it, and it starts the buffer or a line). sudo
    /// writes the prompt and then waits for the password, so its prompt is
    /// always the last thing on stderr. A shell echoing or tracing the
    /// command line carries `-p '<marker>'` (`-p <marker>` once a tracing
    /// shell has removed the quotes): the marker comes after other text on
    /// its line (`-p `, a space or a quote), never at a line start, so it
    /// does not count however the shell splits its writes into chunks.
    pub(crate) fn push(&mut self, data: &[u8]) -> bool {
        self.buf.push_str(&String::from_utf8_lossy(data));
        if self.buf.len() > MAX_STDERR {
            let mut cut = self.buf.len() - MAX_STDERR;
            while !self.buf.is_char_boundary(cut) {
                cut += 1;
            }
            self.buf.drain(..cut);
        }
        self.buf
            .strip_suffix(self.marker.as_str())
            .is_some_and(|before| before.is_empty() || before.ends_with('\n'))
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

/// Reads channel messages until the marker is the whole last line of stderr.
/// sudo exiting first (or the channel ending, or the timeout) is an error;
/// nothing was written.
pub(crate) async fn wait_for_marker(
    channel: &mut ReplayChannel,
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
/// `sudo -S -p '<marker>' -v && printf '%s\n' '<done>' && sudo -n …`,
/// written at most once while the channel is drained
/// (`crate::transport::drain_channel_cancellable`). Only `sudo -v` runs
/// before the done marker, and that marker goes to stdout without any
/// redirection, so it means the same in every shell: the first stdout byte
/// ends the feed for good (the transport drops it), whatever comes on stderr
/// afterwards.
pub(crate) struct PasswordFeed {
    watch: StderrWatch,
    line: zeroize::Zeroizing<Vec<u8>>,
    pub(crate) deadline: tokio::time::Instant,
}

/// What a channel message means for a pending [`PasswordFeed`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FeedStep {
    Wait,
    /// The marker is the whole last line of stderr and nothing came on stdout
    /// before it.
    Write,
    /// sudo did not ask (stdout came first, e.g. the done marker, or the
    /// command ended): close stdin without writing.
    CloseStdin,
}

impl PasswordFeed {
    pub(crate) fn new(marker: &str, password: &secrecy::SecretString, timeout: Duration) -> Self {
        let secret = secrecy::ExposeSecret::expose_secret(password).as_bytes();
        let mut line = zeroize::Zeroizing::new(Vec::with_capacity(secret.len() + 1));
        line.extend_from_slice(secret);
        line.push(b'\n');
        Self {
            watch: StderrWatch::new(marker),
            line,
            deadline: tokio::time::Instant::now() + timeout,
        }
    }

    pub(crate) fn step(&mut self, msg: &ChannelMsg) -> FeedStep {
        match msg {
            ChannelMsg::ExtendedData { data, ext } if *ext == STDERR_EXT => {
                if self.watch.push(data) {
                    FeedStep::Write
                } else {
                    FeedStep::Wait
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

    /// The password line for `Channel::data_bytes`; the feed is used up.
    /// The buffer stays in its `Zeroizing` wrapper, so it is zeroed when the
    /// channel drops the last reference after sending.
    pub(crate) fn into_line(self) -> bytes::Bytes {
        zeroized_bytes(self.line)
    }
}

#[derive(Default)]
struct BridgeState {
    wrong_password: bool,
    not_allowed: Option<String>,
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
    mut channel: ReplayChannel,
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

/// `line` as `Bytes` that zero the buffer when the last reference is dropped
/// (after the channel has sent it).
pub(crate) fn zeroized_bytes(line: zeroize::Zeroizing<Vec<u8>>) -> bytes::Bytes {
    bytes::Bytes::from_owner(line)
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

    #[test]
    fn marker_inside_an_echoed_command_line_is_not_the_prompt() {
        let mut w = StderrWatch::new("smart-ssh-sudo-abc:");
        assert!(!w.push(b"fish: Unknown command: sudo -S -p 'smart-ssh-sudo-abc:' -v\n"));
        assert!(!w.push(b"sudo -S -p 'smart-ssh-sudo-abc:' -v && x\n"));
        assert!(!w.push(b"\n"));
        assert!(w.push(b"smart-ssh-sudo-abc:"));
        let mut f = feed();
        assert_eq!(
            f.step(&stderr(b"err: -p 'smart-ssh-sudo-abc:' -v && printf\n")),
            FeedStep::Wait
        );
    }

    #[test]
    fn marker_in_the_middle_of_a_line_is_not_the_prompt() {
        let mut w = StderrWatch::new("smart-ssh-sudo-abc:");
        assert!(!w.push(b"warning: smart-ssh-sudo-abc:"));
        w.reset();
        assert!(!w.push(b"ok\nnote smart-ssh-sudo-abc:"));
        let mut f = feed();
        assert_eq!(f.step(&stderr(b"x smart-ssh-sudo-abc:")), FeedStep::Wait);
        assert_eq!(f.step(&stderr(b"\nsmart-ssh-sudo-abc:")), FeedStep::Write);
    }

    fn stderr_chunk(c: &[u8]) -> ChannelMsg {
        ChannelMsg::ExtendedData {
            data: bytes::Bytes::copy_from_slice(c),
            ext: STDERR_EXT,
        }
    }

    #[test]
    fn echoed_command_line_never_yields_the_prompt_in_any_chunking() {
        let line = "+ sudo -S -p 'smart-ssh-sudo-abc:' -v && printf x";
        // One byte per chunk, one word per chunk, and the whole line.
        let bytes: Vec<&[u8]> = line.as_bytes().chunks(1).collect();
        let words: Vec<&[u8]> = line.split_inclusive(' ').map(str::as_bytes).collect();
        for chunks in [bytes, words, vec![line.as_bytes()]] {
            let mut f = feed();
            for c in chunks {
                assert_eq!(f.step(&stderr_chunk(c)), FeedStep::Wait);
            }
        }
    }

    #[test]
    fn unquoted_trace_line_never_yields_the_prompt_in_any_chunking() {
        // `sh -x` prints the line after quote removal: the marker follows
        // `-p ` followed by one space, in the middle or at the very end of the line.
        for line in [
            "+ sudo -S -p smart-ssh-sudo-abc: -v && printf x",
            "+ sudo -S -p smart-ssh-sudo-abc:",
        ] {
            let bytes: Vec<&[u8]> = line.as_bytes().chunks(1).collect();
            let words: Vec<&[u8]> = line.split_inclusive(' ').map(str::as_bytes).collect();
            for chunks in [bytes, words, vec![line.as_bytes()]] {
                let mut f = feed();
                for c in chunks {
                    assert_eq!(f.step(&stderr_chunk(c)), FeedStep::Wait);
                }
            }
        }
    }

    #[test]
    fn real_prompt_after_more_than_max_stderr_is_found() {
        let noise = format!("{}\n", "x".repeat(100));
        let rounds = MAX_STDERR / noise.len() + 5;
        let mut w = StderrWatch::new("smart-ssh-sudo-abc:");
        for _ in 0..rounds {
            assert!(!w.push(noise.as_bytes()));
        }
        assert!(w.push(b"smart-ssh-sudo-abc:"));
        let mut f = feed();
        for _ in 0..rounds {
            assert_eq!(f.step(&stderr_chunk(noise.as_bytes())), FeedStep::Wait);
        }
        assert_eq!(f.step(&stderr(b"smart-ssh-sudo-abc:")), FeedStep::Write);
    }

    fn feed() -> PasswordFeed {
        let password = secrecy::SecretString::from("pw".to_string());
        PasswordFeed::new("smart-ssh-sudo-abc:", &password, Duration::from_secs(1))
    }

    #[test]
    fn feed_writes_only_after_the_marker_on_stderr() {
        let mut f = feed();
        assert_eq!(f.step(&stderr(b"[lecture]\n")), FeedStep::Wait);
        assert_eq!(f.step(&stderr(b"smart-ssh-su")), FeedStep::Wait);
        assert_eq!(f.step(&stderr(b"do-abc:")), FeedStep::Write);
        assert_eq!(&f.into_line()[..], b"pw\n");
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
    fn denial_is_recognised_and_marker_stripped() {
        let mut w = StderrWatch::new("m-1:");
        w.push(b"sudo: alice is not allowed to run sudo on h.\n");
        assert!(w.denial().unwrap().contains("not allowed"));
    }
}
