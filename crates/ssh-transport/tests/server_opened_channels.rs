//! Issue #1721: channels the server opens on its own (X11, agent, session, direct and
//! forwarded TCP/streamlocal) are refused with `AdministrativelyProhibited`, and the connection
//! keeps working. The in-process server opens them on request (exec command
//! `open-server-channels <kind> <n>`).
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
async fn refused_count(kind: &str, count: usize) -> usize {
    let server = RunningTestServer::start().await;
    let mut transport = connect_trusted(&server).await;
    let out = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        transport.execute(&format!("open-server-channels {kind} {count}")),
    )
    .await
    .expect("opening channels must not hang")
    .expect("the exec command runs");
    let text = String::from_utf8(out.stdout).unwrap();
    let refused = text
        .trim()
        .strip_prefix("refused:")
        .expect("server reports a count")
        .parse()
        .unwrap();
    let after = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        transport.execute("ping"),
    )
    .await
    .expect("exec after refused opens must not hang")
    .expect("exec after refused opens succeeds");
    assert_eq!(after.stdout, b"echo:ping\n");
    assert_eq!(after.exit_code, Some(0));
    refused
}

#[tokio::test]
async fn test_server_opened_x11_channel_is_refused() {
    assert_eq!(refused_count("x11", 1).await, 1);
}

#[tokio::test]
async fn test_server_opened_agent_channel_is_refused() {
    assert_eq!(refused_count("agent", 1).await, 1);
}

#[tokio::test]
async fn test_server_opened_forwarded_tcpip_channel_is_refused() {
    assert_eq!(refused_count("forwarded-tcpip", 1).await, 1);
}

#[tokio::test]
async fn test_server_opened_session_channel_is_refused() {
    assert_eq!(refused_count("session", 1).await, 1);
}

#[tokio::test]
async fn test_server_opened_direct_tcpip_channel_is_refused() {
    assert_eq!(refused_count("direct-tcpip", 1).await, 1);
}

#[tokio::test]
async fn test_server_opened_direct_streamlocal_channel_is_refused() {
    assert_eq!(refused_count("direct-streamlocal", 1).await, 1);
}

#[tokio::test]
async fn test_server_opened_forwarded_streamlocal_channel_is_refused() {
    assert_eq!(refused_count("forwarded-streamlocal", 1).await, 1);
}

#[tokio::test]
async fn test_a_thousand_server_opened_channels_are_all_refused() {
    assert_eq!(refused_count("x11", 1000).await, 1000);
}
