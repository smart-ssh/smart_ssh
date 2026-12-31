//! Issue #2337: a session channel nobody holds any more is closed on the
//! server while the connection stays up, closing it never stalls the
//! connection, its open is issued by the caller, and a cancel wins over the
//! sudo password.
#![expect(clippy::unwrap_used, reason = "integration test")]
#![allow(
    dead_code,
    reason = "shared fixtures; this file uses only part of them"
)]
mod fixtures;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use secrecy::SecretString;
use ssh_manager_core::profiles::{
    AuthMethod, CredentialError, CredentialRef, CredentialResult, CredentialStore,
};
use ssh_manager_core::ssh::{
    exec_output_channel, ConnectionTarget, Hop, HostKeyDecision, HostKeyStore, KeyFileContent,
    KeyFileError, KeyFileFacts, KeyFileReader, PtySize, RunningExec, SshError, SshTransport,
    TaskSpawner,
};
use ssh_transport::ConnectOutcome;

use fixtures::connect_plain::connect_plain;
use fixtures::test_server::{
    RunningTestServer, Signal, SILENT_SHELL_COLS, TEST_PASSWORD, TEST_USERNAME,
};

const WAIT: Duration = Duration::from_secs(10);
const MARKER: &str = "[smart-ssh-sudo-prompt]";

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
    fn get(&self, _r: &CredentialRef) -> CredentialResult<SecretString> {
        Ok(SecretString::from(TEST_PASSWORD.to_string()))
    }
    fn set(&self, _r: &CredentialRef, _v: SecretString) -> CredentialResult<()> {
        Ok(())
    }
    fn delete(&self, r: &CredentialRef) -> CredentialResult<()> {
        Err(CredentialError::NotFound(r.clone()))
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
    match connect_plain(&target, &Credentials, &NoKeyFiles, Arc::new(host_keys))
        .await
        .expect("connect")
    {
        ConnectOutcome::Connected(t) => t,
        ConnectOutcome::PendingHostKeyConfirmation { .. } => panic!("host key was trusted"),
    }
}

async fn assert_raised(signal: &Signal, what: &str) {
    assert!(signal.raised_within(WAIT).await, "{what}");
}

/// The close reached the server and the connection still works.
async fn assert_closed_and_connected(
    server: &RunningTestServer,
    transport: &mut Box<dyn SshTransport>,
) {
    assert_raised(
        &server.sftp_open_signals.channel_closed,
        "the server-side channel was left open",
    )
    .await;
    transport.execute("still-there").await.expect("connected");
}

fn size(cols: u16) -> PtySize {
    PtySize { cols, rows: 24 }
}

#[tokio::test]
async fn test_a_dropped_shell_is_closed_on_the_server() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let shell = transport.open_shell(size(80)).await.expect("shell");
    drop(shell);
    assert_closed_and_connected(&server, &mut transport).await;
}

#[tokio::test]
async fn test_an_abandoned_shell_open_closes_the_channel() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    tokio::select! {
        res = transport.open_shell(size(u16::try_from(SILENT_SHELL_COLS).unwrap())) => panic!("{:?}", res.err()),
        () = assert_raised(&server.sftp_open_signals.shell_requested, "no shell request") => {}
    }
    assert_closed_and_connected(&server, &mut transport).await;
}

#[tokio::test]
async fn test_a_dropped_running_command_is_interrupted_and_closed() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let running = transport
        .start_exec("never-ending", None)
        .await
        .expect("start")
        .expect("a separate run");
    drop(running);
    assert_raised(&server.sftp_open_signals.signal_received, "no signal").await;
    assert_closed_and_connected(&server, &mut transport).await;
}

#[tokio::test]
async fn test_an_abandoned_command_request_is_interrupted_and_closed() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    tokio::select! {
        res = transport.execute("never-ending") => panic!("{:?}", res.err()),
        sent = server.first_line_sent.sent_within(WAIT) => assert!(sent),
    }
    assert_raised(&server.sftp_open_signals.signal_received, "no signal").await;
    assert_closed_and_connected(&server, &mut transport).await;
}

/// A stop at the output cap is not a cancel: the channel is closed without
/// the interrupt signal. The server reads the channel's messages in order, so a
/// signal would have arrived before the close.
#[tokio::test]
async fn test_the_output_cap_closes_without_an_interrupt() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    transport.set_max_output_bytes(1);
    let output = tokio::time::timeout(WAIT, transport.execute("flood-unread"))
        .await
        .expect("the stop at the cap hung")
        .expect("capped");
    assert!(output.truncated);
    assert_closed_and_connected(&server, &mut transport).await;
    assert!(
        !server
            .sftp_open_signals
            .signal_received
            .raised_within(Duration::ZERO)
            .await,
        "the cap sent a signal"
    );
}

/// Abandoned while the server has not yet confirmed the channel open.
#[tokio::test]
async fn test_a_command_abandoned_before_the_channel_confirmation_closes_the_channel() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    transport.execute("sftp-mode slow-open 2").await.unwrap();
    tokio::select! {
        res = transport.execute("c") => panic!("{:?}", res.err()),
        () = assert_raised(&server.sftp_open_signals.open_requested, "no open") => {}
    }
    assert_raised(
        &server.sftp_open_signals.channel_closed,
        "the late-confirmed channel was left open",
    )
    .await;
}

/// The server must see the open although no task of the transport ever runs:
/// the request is issued by the caller's own poll, so a gate on that poll
/// covers it.
#[tokio::test]
async fn test_the_channel_open_is_issued_by_the_callers_poll() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    transport.execute("sftp-mode slow-open 1").await.unwrap();
    transport.set_task_spawner(TaskSpawner::new(|_, _| false));
    {
        let open = transport.open_shell(size(80));
        tokio::select! {
            biased;
            res = open => panic!("{:?}", res.err()),
            () = std::future::ready(()) => {}
        }
    }
    assert_raised(&server.sftp_open_signals.open_requested, "no open").await;
}

struct StalledConnection {
    transport: Box<dyn SshTransport>,
    unread: Box<dyn RunningExec>,
}

/// A connection whose task waits on a command channel nobody reads, with
/// enough other channels that closing them fills the connection's queue.
async fn stall_on_an_unread_command(server: &RunningTestServer) -> StalledConnection {
    let mut transport = connect_trusted(server).await;
    // The unread command stops at its first byte when it is run.
    transport.set_max_output_bytes(1);
    let mut others = Vec::new();
    for _ in 0..8 {
        others.push(start(&mut transport, "stay-open").await);
    }
    let unread = start(&mut transport, "flood-unread").await;
    // Stalled once a further request gets no answer any more.
    tokio::time::timeout(WAIT * 2, async {
        while tokio::time::timeout(Duration::from_secs(3), transport.execute("probe"))
            .await
            .is_ok()
        {}
    })
    .await
    .expect("the unread channel did not stall the connection");
    // Their close requests now wait for room in the queue.
    drop(others);
    tokio::task::yield_now().await;
    StalledConnection { transport, unread }
}

async fn start(transport: &mut Box<dyn SshTransport>, command: &str) -> Box<dyn RunningExec> {
    transport
        .start_exec(command, None)
        .await
        .expect("start")
        .expect("a separate run")
}

async fn assert_usable(transport: &mut Box<dyn SshTransport>) {
    tokio::time::timeout(WAIT, transport.execute("still-there"))
        .await
        .expect("the connection stayed stalled")
        .expect("connected");
}

#[tokio::test]
async fn test_dropping_an_unread_channel_does_not_stall_the_connection() {
    let server = RunningTestServer::start().await;
    let mut stalled = stall_on_an_unread_command(&server).await;
    drop(stalled.unread);
    assert_usable(&mut stalled.transport).await;
}

#[tokio::test]
async fn test_cancelling_an_unread_command_does_not_stall_the_connection() {
    let server = RunningTestServer::start().await;
    let mut stalled = stall_on_an_unread_command(&server).await;
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    cancel.send(()).unwrap();
    let (sink, _rx) = exec_output_channel();
    let outcome = tokio::time::timeout(WAIT, stalled.unread.run(cancelled, sink))
        .await
        .expect("the cancel hung")
        .expect("cancelled");
    assert!(outcome.cancelled);
    assert_usable(&mut stalled.transport).await;
}

#[tokio::test]
async fn test_the_output_cap_on_an_unread_command_does_not_stall_the_connection() {
    let server = RunningTestServer::start().await;
    let mut stalled = stall_on_an_unread_command(&server).await;
    let (_cancel, cancelled) = tokio::sync::oneshot::channel();
    let (sink, _rx) = exec_output_channel();
    let outcome = tokio::time::timeout(WAIT, stalled.unread.run(cancelled, sink))
        .await
        .expect("the stop at the cap hung")
        .expect("capped");
    assert!(outcome.output.truncated);
    assert_usable(&mut stalled.transport).await;
}

/// The run is dropped while its close requests still wait for room in the
/// queue: the channel is closed all the same.
#[tokio::test]
async fn test_an_abandoned_cancel_still_closes_the_channel() {
    let server = RunningTestServer::start().await;
    let mut stalled = stall_on_an_unread_command(&server).await;
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    cancel.send(()).unwrap();
    let (sink, _rx) = exec_output_channel();
    {
        let run = stalled.unread.run(cancelled, sink);
        tokio::select! {
            biased;
            outcome = run => panic!("the queue had room: {:?}", outcome.map(|o| o.cancelled)),
            () = std::future::ready(()) => {}
        }
    }
    assert_raised(
        &server.sftp_open_signals.channel_closed,
        "the abandoned cancel left the channel open",
    )
    .await;
    assert_usable(&mut stalled.transport).await;
}

async fn start_prompting_command(transport: &mut Box<dyn SshTransport>) -> Box<dyn RunningExec> {
    let command = format!("sudo -S -k -p '{MARKER}' /promptnow/sftp-server");
    transport
        .start_exec_with_sudo_password(&command, MARKER, &SecretString::from("secret".to_string()))
        .await
        .expect("start")
        .expect("a separate run")
}

/// The cancel and the prompt are ready together: the cancel is taken first.
/// Repeated, because an unbiased choice would only fail every other time.
#[tokio::test]
async fn test_cancel_ready_with_the_prompt_writes_no_password_byte() {
    for _ in 0..20 {
        let server = RunningTestServer::start().await;
        let mut transport = connect_trusted(&server).await;
        let running = start_prompting_command(&mut transport).await;
        // The reply to this comes after the prompt, so the prompt now waits
        // in the command's channel.
        transport.execute("round-trip").await.unwrap();

        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        cancel.send(()).unwrap();
        let (sink, _rx) = exec_output_channel();
        let outcome = tokio::time::timeout(WAIT, running.run(cancelled, sink))
            .await
            .expect("must not hang")
            .expect("cancelled");

        assert!(outcome.cancelled);
        assert_eq!(outcome.sudo_password_written, Some(false));
        assert_raised(&server.sftp_open_signals.sudo_stdin_ended, "no end").await;
        assert!(server.sudo_stdin.lock().unwrap().is_empty());
    }
}

/// The password write waits for the server's window: a cancel drops it.
#[tokio::test]
async fn test_cancel_drops_a_password_write_that_waits_for_the_server() {
    let server = RunningTestServer::start_with_tiny_channel_window().await;
    let mut transport = connect_trusted(&server).await;
    let running = start_prompting_command(&mut transport).await;
    let (cancel, cancelled) = tokio::sync::oneshot::channel();
    let (sink, _rx) = exec_output_channel();

    let stop = async {
        assert_raised(&server.sftp_open_signals.sudo_stdin_received, "no write").await;
        cancel.send(()).unwrap();
    };
    let (outcome, ()) = tokio::time::timeout(WAIT, async {
        tokio::join!(running.run(cancelled, sink), stop)
    })
    .await
    .expect("the waiting write was not cancelled");

    let outcome = outcome.expect("cancelled");
    assert!(outcome.cancelled);
    // Part of the line is out, so it is reported as written.
    assert_eq!(outcome.sudo_password_written, Some(true));
    assert_raised(&server.sftp_open_signals.sudo_stdin_ended, "no end").await;
    // Only what fitted into the window.
    assert_eq!(server.sudo_stdin.lock().unwrap().as_slice(), b"s");
}
