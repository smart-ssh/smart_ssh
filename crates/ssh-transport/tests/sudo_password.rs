//! Issue #1191: the sudo password path of the elevated file browser
//! (`open_sftp_via_exec_with_sudo_password`) against the in-process server,
//! which simulates `sudo -S -k -p '<marker>'`.
#![expect(clippy::unwrap_used, reason = "integration test")]
#![allow(
    dead_code,
    reason = "shared fixtures; this file uses only part of them"
)]
mod fixtures;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use secrecy::SecretString;
use ssh_manager_core::profiles::{
    AuthMethod, CredentialError, CredentialRef, CredentialResult, CredentialStore,
};
use ssh_manager_core::ssh::{
    exec_output_channel, ConnectionTarget, ExecOutcome, Hop, HostKeyDecision, HostKeyStore,
    KeyFileContent, KeyFileError, KeyFileFacts, KeyFileReader, SshError, SshTransport,
    SudoPromptError,
};
use ssh_transport::ConnectOutcome;

use fixtures::connect_plain::connect_plain;
use fixtures::test_server::{sftp_local_path, RunningTestServer, TEST_PASSWORD, TEST_USERNAME};

struct NoKeyFiles;
impl KeyFileReader for NoKeyFiles {
    fn read(&self, _p: &str, _e: bool) -> Result<KeyFileContent, KeyFileError> {
        unreachable!()
    }
    fn inspect(&self, _p: &str) -> KeyFileFacts {
        unreachable!()
    }
}

struct Credentials;
impl CredentialStore for Credentials {
    fn get(&self, r: &CredentialRef) -> CredentialResult<SecretString> {
        if r.as_str() == "pw" {
            Ok(SecretString::from(TEST_PASSWORD.to_string()))
        } else {
            Err(CredentialError::NotFound(r.clone()))
        }
    }
    fn set(&self, _r: &CredentialRef, _v: SecretString) -> CredentialResult<()> {
        Ok(())
    }
    fn delete(&self, _r: &CredentialRef) -> CredentialResult<()> {
        Ok(())
    }
}

#[derive(Default)]
struct HostKeys(Mutex<HashMap<(String, u16), Vec<u8>>>);
impl HostKeyStore for HostKeys {
    fn check(&self, host: &str, port: u16, key: &[u8]) -> HostKeyDecision {
        match self.0.lock().unwrap().get(&(host.to_string(), port)) {
            Some(k) if k.as_slice() == key => HostKeyDecision::Trusted,
            _ => HostKeyDecision::Unknown {
                fingerprint: String::new(),
            },
        }
    }
    fn trust(&self, _h: &str, _p: u16, _k: &[u8]) -> Result<(), SshError> {
        Ok(())
    }
}

async fn connect_trusted(server: &RunningTestServer) -> Box<dyn SshTransport> {
    let port = server.addr.port();
    let host_keys = HostKeys::default();
    host_keys.0.lock().unwrap().insert(
        ("127.0.0.1".to_string(), port),
        server.host_public_key.clone(),
    );
    let host_keys: Arc<dyn HostKeyStore> = Arc::new(host_keys);
    let target = ConnectionTarget {
        hops: vec![Hop {
            host: "127.0.0.1".to_string(),
            port,
            username: TEST_USERNAME.to_string(),
            auth: AuthMethod::Password {
                credential_ref: CredentialRef::new("pw"),
            },
        }],
    };
    match connect_plain(&target, &Credentials, &NoKeyFiles, host_keys)
        .await
        .expect("connect")
    {
        ConnectOutcome::Connected(t) => t,
        ConnectOutcome::PendingHostKeyConfirmation { .. } => panic!("host key was trusted"),
    }
}

fn sudo_password(value: &str) -> secrecy::SecretString {
    secrecy::SecretString::from(value.to_string())
}

const MARKER: &str = "smart-ssh-sudo-0123456789abcdef:";
const DONE: &str = "smart-ssh-sudo-done-0123456789abcdef:";

fn pw_command(dir: &str) -> String {
    format!("sudo -S -k -p '{MARKER}' /{dir}/sftp-server")
}

/// Issue #1191: the password is written once the marker is the whole last
/// line, exactly once, and SFTP then runs on the same channel.
#[tokio::test]
async fn test_sudo_password_path_writes_password_once_marker_is_last_line() {
    let server = RunningTestServer::start().await;
    std::fs::create_dir(sftp_local_path(&server, "/elevated")).unwrap();
    std::fs::write(
        sftp_local_path(&server, "/elevated/nur-erhoeht.txt"),
        b"root",
    )
    .unwrap();
    let mut transport = connect_trusted(&server).await;

    let mut sftp = transport
        .open_sftp_via_exec_with_sudo_password(&pw_command("pw"), MARKER, &sudo_password("secret"))
        .await
        .map_err(|e| format!("{e:?}"))
        .expect("the correct password opens the channel");
    let names: Vec<String> = sftp
        .list_dir("/")
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, vec!["nur-erhoeht.txt".to_string()]);
    assert_eq!(server.sudo_stdin.lock().unwrap().as_slice(), b"secret\n");
}

/// Issue #1191: no marker → the channel is closed and not one password byte
/// reaches the server.
#[tokio::test]
async fn test_sudo_password_path_without_marker_writes_nothing() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;

    let err = transport
        .open_sftp_via_exec_with_sudo_password(
            &pw_command("noprompt"),
            MARKER,
            &sudo_password("secret"),
        )
        .await
        .err()
        .expect("no prompt means failure");
    assert!(matches!(err, SudoPromptError::NoPrompt), "{err:?}");
    assert!(server.sudo_stdin.lock().unwrap().is_empty());
}

/// Issue #1191: a second marker means the password was rejected.
#[tokio::test]
async fn test_sudo_password_path_second_marker_is_wrong_password() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;

    let err = transport
        .open_sftp_via_exec_with_sudo_password(&pw_command("pw"), MARKER, &sudo_password("nope"))
        .await
        .err()
        .expect("wrong password means failure");
    assert!(matches!(err, SudoPromptError::WrongPassword), "{err:?}");
    // No retry with the same password.
    assert_eq!(server.sudo_stdin.lock().unwrap().as_slice(), b"nope\n");
}

/// Issue #1191: "not allowed" on stderr before any prompt.
#[tokio::test]
async fn test_sudo_password_path_not_allowed() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;

    let err = transport
        .open_sftp_via_exec_with_sudo_password(
            &pw_command("notallowed"),
            MARKER,
            &sudo_password("secret"),
        )
        .await
        .err()
        .expect("not allowed means failure");
    assert!(matches!(err, SudoPromptError::NotAllowed(_)), "{err:?}");
    assert!(server.sudo_stdin.lock().unwrap().is_empty());
}

async fn run_ai_command(transport: &mut dyn SshTransport, tail: &str) -> ExecOutcome {
    run_ai_command_with(transport, tail, "secret").await
}

async fn run_ai_command_with(
    transport: &mut dyn SshTransport,
    tail: &str,
    password: &str,
) -> ExecOutcome {
    let running = transport
        .start_exec_with_sudo_password(
            &format!(
                "sudo -S -p '{MARKER}' -v && printf '%s\\n' '{DONE}' && sudo -n {tail}; exit $?"
            ),
            MARKER,
            &sudo_password(password),
        )
        .await
        .unwrap()
        .expect("the SSH transport supports the password feed");
    let (_cancel_tx, cancel) = tokio::sync::oneshot::channel();
    let (sink, _chunks) = exec_output_channel();
    tokio::time::timeout(
        std::time::Duration::from_secs(20),
        running.run(cancel, sink),
    )
    .await
    .expect("stdin is closed, so the command ends")
    .unwrap()
}

/// Spec 0018: an AI command gets the password once, after sudo's prompt, and
/// stdin is closed right after it, so the command itself reads nothing more.
#[tokio::test]
async fn test_ai_command_gets_the_password_only_at_the_prompt_then_eof() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;

    let outcome = run_ai_command(transport.as_mut(), "ask").await;
    assert_eq!(outcome.output.stdout, format!("{DONE}\nran\n").into_bytes());
    assert_eq!(outcome.output.exit_code, Some(0));
    assert_eq!(server.sudo_stdin.lock().unwrap().as_slice(), b"secret\n");
    assert_eq!(outcome.sudo_password_written, Some(true));
}

/// Issue #2023: stderr text without a newline right before the prompt: the
/// marker is not the whole last line, so nothing is written and the result
/// says so (the marker is in the output all the same).
#[tokio::test]
async fn test_ai_command_with_text_glued_to_the_prompt_reports_not_written() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;

    let outcome = run_ai_command(transport.as_mut(), "glued").await;
    assert!(server.sudo_stdin.lock().unwrap().is_empty());
    assert_eq!(outcome.sudo_password_written, Some(false));
    assert!(String::from_utf8_lossy(&outcome.output.stderr).contains(MARKER));
}

/// Spec 0018: when sudo does not ask (cached credentials, NOPASSWD), not one
/// password byte is written; the command sees only the end of stdin.
#[tokio::test]
async fn test_ai_command_without_prompt_gets_no_password() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;

    let outcome = run_ai_command(transport.as_mut(), "noprompt").await;
    assert_eq!(outcome.output.stdout, format!("{DONE}\nran\n").into_bytes());
    assert!(server.sudo_stdin.lock().unwrap().is_empty());
    assert_eq!(outcome.sudo_password_written, Some(false));
}

/// Spec 0018: the started command prints the prompt marker itself (sudo did
/// not ask, e.g. because it runs as the login user or as root), after a
/// large stderr block: it comes after the done marker on stdout, so not one
/// password byte is written.
#[tokio::test]
async fn test_ai_command_forging_the_prompt_gets_no_password() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;

    let outcome = run_ai_command(transport.as_mut(), "forged").await;
    assert_eq!(outcome.output.exit_code, Some(0));
    assert!(server.sudo_stdin.lock().unwrap().is_empty());
}

/// Spec 0018: a rejected password is not sent again; sudo's second prompt
/// sees only the end of stdin.
#[tokio::test]
async fn test_ai_command_wrong_password_is_written_once() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;

    let outcome = run_ai_command_with(transport.as_mut(), "ask", "nope").await;
    assert_eq!(outcome.output.exit_code, Some(1));
    assert_eq!(server.sudo_stdin.lock().unwrap().as_slice(), b"nope\n");
}

/// Spec 0018: no prompt within the prompt time and no output: stdin is
/// closed without a password byte, and the command ends.
#[tokio::test]
async fn test_ai_command_without_prompt_or_output_gets_eof_after_the_timeout() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;

    let outcome = run_ai_command(transport.as_mut(), "silent").await;
    assert_eq!(outcome.output.exit_code, Some(0));
    assert!(server.sudo_stdin.lock().unwrap().is_empty());
}

/// Issue #1665: a refused exec request fails with `SSH_EXEC_UNAVAILABLE`
/// right away instead of waiting for the channel to end.
#[tokio::test]
async fn test_refused_exec_request_is_exec_unavailable() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport.execute("refused-exec"),
    )
    .await
    .expect("a refused exec must not hang");
    let err = res.expect_err("refused exec must fail");
    assert_eq!(err.code(), "SSH_EXEC_UNAVAILABLE", "{err:?}");
}

/// Issue #2329: for the elevated recursive command, output before a refusal
/// means the command may have run, so the start fails with something other
/// than `SSH_EXEC_UNAVAILABLE`, which a caller reads as "nothing ran".
#[tokio::test]
async fn test_elevated_exec_refused_after_output_is_not_exec_unavailable() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport.start_exec_elevated("output-then-refused", None),
    )
    .await
    .expect("a refused exec must not hang");
    let err = res.err().expect("refused exec must fail");
    assert_eq!(err.code(), "SSH_CHANNEL_ERROR", "{err:?}");
}

/// Issue #2329: every other caller keeps `SSH_EXEC_UNAVAILABLE` for the same
/// refusal.
#[tokio::test]
async fn test_plain_exec_refused_after_output_stays_exec_unavailable() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport.start_exec("output-then-refused", None),
    )
    .await
    .expect("a refused exec must not hang");
    let err = res.err().expect("refused exec must fail");
    assert_eq!(err.code(), "SSH_EXEC_UNAVAILABLE", "{err:?}");
}

async fn run_status_then_disconnect(elevated: bool) -> Result<ExecOutcome, SshError> {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let started = if elevated {
        transport
            .start_exec_elevated("status-then-disconnect", None)
            .await
    } else {
        transport.start_exec("status-then-disconnect", None).await
    };
    let running = started
        .unwrap()
        .expect("the SSH transport supports the split start");
    let (_cancel_tx, cancel) = tokio::sync::oneshot::channel();
    let (sink, _chunks) = exec_output_channel();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        running.run(cancel, sink),
    )
    .await
    .expect("the ended session ends the run")
}

/// Issue #2329: for the elevated recursive command, a result whose channel
/// the server never closed (the session ended after the exit status) is an
/// error of the running command, not a complete result.
#[tokio::test]
async fn test_elevated_exec_without_channel_close_is_an_error() {
    let res = run_status_then_disconnect(true).await;
    assert!(res.is_err(), "{res:?}");
}

/// Issue #2329: every other caller keeps what arrived before the session
/// went away.
#[tokio::test]
async fn test_plain_exec_without_channel_close_keeps_its_output() {
    let res = run_status_then_disconnect(false).await;
    assert!(res.is_ok(), "{res:?}");
}

/// Issue #1665: a refused shell request fails `open_shell` with
/// `SSH_SHELL_UNAVAILABLE` right away.
#[tokio::test]
async fn test_refused_shell_request_is_shell_unavailable() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport.open_shell(ssh_manager_core::ssh::PtySize {
            cols: fixtures::test_server::REFUSE_SHELL_COLS as u16,
            rows: 24,
        }),
    )
    .await
    .expect("a refused shell must not hang");
    let err = res.err().expect("refused shell must fail");
    assert_eq!(err.code(), "SSH_SHELL_UNAVAILABLE", "{err:?}");
}

/// A refused PTY request fails `open_shell` with `SSH_SHELL_UNAVAILABLE` and
/// closes the channel (seen by the server), instead of leaving it open.
#[tokio::test]
async fn test_refused_pty_request_closes_channel() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport.open_shell(ssh_manager_core::ssh::PtySize {
            cols: fixtures::test_server::REFUSE_PTY_COLS as u16,
            rows: 24,
        }),
    )
    .await
    .expect("a refused PTY must not hang");
    let err = res.err().expect("refused PTY must fail");
    assert_eq!(err.code(), "SSH_SHELL_UNAVAILABLE", "{err:?}");
    assert!(
        server
            .refused_pty_channel
            .closed_within(std::time::Duration::from_secs(5))
            .await,
        "the channel of the refused PTY request must be closed"
    );
}

/// Issue #1767: a server that never answers the exec, shell or SFTP
/// subsystem request makes the call fail with a timeout instead of hanging.
/// Time is paused after the connection stands, so the limit passes at once.
#[tokio::test]
async fn test_unanswered_requests_time_out_instead_of_hanging() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    // Arms the server so that the SFTP subsystem request stays unanswered.
    transport
        .execute("silent-sftp")
        .await
        .expect("the arming exec is answered");
    tokio::time::pause();

    let err = transport
        .execute("silent-exec")
        .await
        .expect_err("an unanswered exec must fail");
    assert_eq!(err.code(), "SSH_TIMEOUT", "{err:?}");

    let err = transport
        .open_shell(ssh_manager_core::ssh::PtySize {
            cols: fixtures::test_server::SILENT_SHELL_COLS as u16,
            rows: 24,
        })
        .await
        .err()
        .expect("an unanswered shell must fail");
    assert_eq!(err.code(), "SSH_TIMEOUT", "{err:?}");

    let err = transport
        .open_sftp()
        .await
        .err()
        .expect("an unanswered sftp must fail");
    assert_eq!(err.code(), "SSH_TIMEOUT", "{err:?}");
}

/// Issue #1843: output, exit status and `Eof` that the server sends before
/// it answers the exec request reach the exec drain, in order.
#[tokio::test]
async fn test_exec_output_before_the_reply_is_delivered() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport.execute("early-exec"),
    )
    .await
    .expect("the early output must not hang the exec")
    .expect("an exec with early output succeeds");
    assert_eq!(outcome.stdout, b"early\n");
    assert_eq!(outcome.exit_code, Some(7));
}

/// Issue #1843: output and `Eof` that the server sends before it answers
/// the shell request are delivered by `read`, in order, then the end.
#[tokio::test]
async fn test_shell_output_and_eof_before_the_reply_are_delivered() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let mut shell = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        transport.open_shell(ssh_manager_core::ssh::PtySize {
            cols: fixtures::test_server::EARLY_SHELL_COLS as u16,
            rows: 24,
        }),
    )
    .await
    .expect("early output must not hang the shell")
    .expect("a shell with early output opens");
    async fn read(shell: &mut Box<dyn ssh_manager_core::ssh::InteractiveShell>) -> Vec<u8> {
        tokio::time::timeout(std::time::Duration::from_secs(5), shell.read())
            .await
            .expect("the early output is replayed, not awaited")
            .unwrap()
    }
    assert_eq!(read(&mut shell).await, b"one");
    assert_eq!(read(&mut shell).await, b"two");
    assert!(read(&mut shell).await.is_empty());
}

/// Issue #1843: the PTY request and the shell request share one early-output
/// cap: each request alone stays below it, together they overflow.
#[tokio::test]
async fn test_early_output_over_pty_and_shell_requests_shares_one_cap() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        transport.open_shell(ssh_manager_core::ssh::PtySize {
            cols: fixtures::test_server::CAP_SHELL_COLS as u16,
            rows: 24,
        }),
    )
    .await
    .expect("an overflowing shell must not hang");
    let err = res
        .err()
        .expect("output over the shared cap fails the open");
    assert_eq!(err.code(), "SSH_CHANNEL_ERROR", "{err:?}");
}
