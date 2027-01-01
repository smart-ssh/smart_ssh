//! Issue #1846: how `open_sftp` ends against servers that close the channel
//! instead of answering, answer slowly, or never answer (the caller cancels).
//! Also: closing a shell under back-pressure (issue #2241).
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
    ConnectionTarget, Hop, HostKeyDecision, HostKeyStore, KeyFileContent, KeyFileError,
    KeyFileFacts, KeyFileReader, PtySize, SshError, SshTransport,
};
use ssh_transport::ConnectOutcome;

use fixtures::connect_plain::connect_plain;
use fixtures::test_server::{RunningTestServer, FLOOD_SHELL_COLS, TEST_PASSWORD, TEST_USERNAME};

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

/// Arms how the server answers later channel-open and `sftp` subsystem
/// requests of this connection (`sftp-mode <mode>`).
async fn arm(transport: &mut Box<dyn SshTransport>, mode: &str) {
    transport
        .execute(&format!("sftp-mode {mode}"))
        .await
        .expect("the arming exec is answered");
}

#[tokio::test]
async fn test_channel_closed_instead_of_reply_is_sftp_unavailable() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    arm(&mut transport, "close-instead-of-reply").await;
    let err = tokio::time::timeout(std::time::Duration::from_secs(10), transport.open_sftp())
        .await
        .expect("must not hang")
        .err()
        .expect("must fail");
    assert!(matches!(err, SshError::SftpUnavailable(_)), "{err:?}");
}

#[tokio::test]
async fn test_channel_closed_during_handshake_is_sftp_unavailable() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    arm(&mut transport, "close-after-accept").await;
    let err = tokio::time::timeout(std::time::Duration::from_secs(10), transport.open_sftp())
        .await
        .expect("must not hang")
        .err()
        .expect("must fail");
    assert!(matches!(err, SshError::SftpUnavailable(_)), "{err:?}");
}

/// A reply after more than the former fixed 4 s step limit still opens SFTP.
#[tokio::test]
async fn test_slow_subsystem_reply_within_the_budget_opens_sftp() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    arm(&mut transport, "slow-reply 6").await;
    tokio::time::pause();
    transport
        .open_sftp()
        .await
        .expect("a slow but working server opens SFTP");
}

/// Cancels `open_sftp` once `signal` fires, i.e. while the server leaves the
/// open (or its subsystem reply) pending.
async fn cancel_when(
    transport: &mut Box<dyn SshTransport>,
    signal: &fixtures::test_server::Signal,
) {
    let cancelled = tokio::select! {
        res = transport.open_sftp() => panic!("the open must stay pending: {:?}", res.err()),
        raised = signal.raised_within(std::time::Duration::from_secs(10)) => raised,
    };
    assert!(cancelled, "the server never saw the request");
}

/// The caller cancels the open while the subsystem reply is pending: the
/// server-side channel must be closed, not left open.
#[tokio::test]
async fn test_cancelled_open_closes_the_channel() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    transport
        .execute("silent-sftp")
        .await
        .expect("the arming exec is answered");
    let signals = &server.sftp_open_signals;
    cancel_when(&mut transport, &signals.subsystem_requested).await;
    assert!(
        signals
            .channel_closed
            .raised_within(std::time::Duration::from_secs(10))
            .await,
        "the cancelled open left the server-side channel open"
    );
}

/// The caller cancels while the server has not yet confirmed the channel
/// open: the channel that is confirmed afterwards must still be closed.
#[tokio::test]
async fn test_cancelled_open_before_the_channel_confirmation_closes_the_channel() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    arm(&mut transport, "slow-open 2").await;
    let signals = &server.sftp_open_signals;
    cancel_when(&mut transport, &signals.open_requested).await;
    assert!(
        signals
            .channel_closed
            .raised_within(std::time::Duration::from_secs(10))
            .await,
        "the late-confirmed channel was left open"
    );
}

/// The open task has already handed the confirmed channel over, but the
/// caller is cancelled before it picks it up: the channel must still be
/// closed. The caller is polled once (so the task starts) and then not at
/// all until the confirmation has long arrived; the runtime has one thread,
/// so the task runs in that gap while the caller cannot.
#[tokio::test(flavor = "current_thread")]
async fn test_cancel_after_the_hand_over_closes_the_channel() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    arm(&mut transport, "slow-open 1").await;
    let signals = &server.sftp_open_signals;
    {
        let open = transport.open_sftp();
        tokio::pin!(open);
        tokio::select! {
            biased;
            res = &mut open => panic!("the open must stay pending: {:?}", res.err()),
            () = std::future::ready(()) => {}
        }
        assert!(
            signals
                .open_requested
                .raised_within(std::time::Duration::from_secs(10))
                .await,
            "the server never saw the request"
        );
        // Not polling `open` here: wait until the server has sent the
        // confirmation, then give the one-thread runtime time to deliver it
        // to the task, which hands the channel over.
        assert!(
            signals
                .open_confirmed
                .raised_within(std::time::Duration::from_secs(10))
                .await,
            "the server never confirmed the open"
        );
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        // `open` is dropped without having read the hand-over.
    }
    assert!(
        signals
            .channel_closed
            .raised_within(std::time::Duration::from_secs(10))
            .await,
        "the handed-over channel was left open"
    );
}

/// The server accepts the subsystem but grants a one-byte window, so the client's
/// INIT is never drained and the handshake never ends. The caller cancels
/// during that handshake: the channel must be closed, which only the
/// handshake guard of the tap's pumps guarantees (a pump stuck in the INIT
/// write is not reached by dropping the `russh-sftp` side).
#[tokio::test]
async fn test_cancelled_open_during_the_handshake_closes_the_channel() {
    let server = RunningTestServer::start_with_tiny_channel_window().await;
    let mut transport = connect_trusted(&server).await;
    arm(&mut transport, "accept-and-stall").await;
    let signals = &server.sftp_open_signals;
    // Boxed (not `pin!`) so that the explicit drop below drops the future.
    let mut open = Box::pin(transport.open_sftp());
    tokio::select! {
        res = &mut open => panic!("the open must stay pending: {:?}", res.err()),
        raised = signals.subsystem_accepted.raised_within(std::time::Duration::from_secs(10)) => {
            assert!(raised, "the server never accepted the subsystem");
        }
    }
    // The first bytes of the client's INIT reached the server; the rest is
    // stuck in the client's write (the window is one byte).
    tokio::select! {
        res = &mut open => panic!("the open must stay pending: {:?}", res.err()),
        raised = signals.handshake_started.raised_within(std::time::Duration::from_secs(10)) => {
            assert!(raised, "the client's INIT never started arriving");
        }
    }
    drop(open);
    assert!(
        signals
            .channel_closed
            .raised_within(std::time::Duration::from_secs(10))
            .await,
        "the open cancelled during the handshake left the server-side channel open"
    );
}

/// Issue #2241: closing reaches the server although the shell's receive
/// buffer is full and nobody reads it, which stalls the whole connection.
#[tokio::test]
async fn test_close_of_a_flooded_shell_reaches_the_server() {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let mut shell = transport
        .open_shell(PtySize {
            cols: u16::try_from(FLOOD_SHELL_COLS).unwrap(),
            rows: 24,
        })
        .await
        .expect("open_shell() sollte gelingen");
    // Lets the flood fill the buffer; a slower flood only makes the test
    // prove less, it cannot fail it.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;

    tokio::time::timeout(std::time::Duration::from_secs(10), shell.close())
        .await
        .expect("close() must not hang")
        .expect("close() succeeds");

    // The shell is still held: the close must not depend on dropping it.
    assert!(
        server
            .flooded_channel
            .closed_within(std::time::Duration::from_secs(10))
            .await,
        "the server never saw the channel close"
    );
    drop(shell);
}
