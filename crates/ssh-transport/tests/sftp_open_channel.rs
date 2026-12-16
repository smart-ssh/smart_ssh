//! Issue #1846: how `open_sftp` ends against servers that close the channel
//! instead of answering, answer slowly, or never answer (the caller cancels).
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
    KeyFileFacts, KeyFileReader, SshError, SshTransport,
};
use ssh_transport::ConnectOutcome;

use fixtures::connect_plain::connect_plain;
use fixtures::test_server::{RunningTestServer, TEST_PASSWORD, TEST_USERNAME};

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

/// Opens `count` server-initiated channels of `kind` and returns how many the
/// client refused with `AdministrativelyProhibited`, then proves the same
/// connection still runs an exec command.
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
    let res =
        tokio::time::timeout(std::time::Duration::from_millis(300), transport.open_sftp()).await;
    assert!(res.is_err(), "the unanswered open is still pending");
    assert!(
        server
            .silent_subsystem_closed
            .closed_within(std::time::Duration::from_secs(10))
            .await,
        "the cancelled open left the server-side channel open"
    );
}
