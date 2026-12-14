//! ProFTPD with `mod_sftp` (issue #1670): a server that speaks only SFTP and
//! refuses shell and exec requests. Scenario `proftpd-sftp`. Run through
//! `tests/sshd/run.sh`.
#![expect(clippy::unwrap_used, reason = "integration test")]

mod sshd_support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use secrecy::SecretString;
use ssh_manager_core::profiles::{
    AuthMethod, CredentialError, CredentialRef, CredentialResult, CredentialStore,
};
use ssh_manager_core::ssh::{
    ConnectionTarget, Hop, HostKeyStore, KeyFileContent, KeyFileError, KeyFileFacts, KeyFileReader,
    NoPrompter, PtySize, SshError, SshTransport,
};
use ssh_transport::{classify_openssh_key, ConnectOutcome, KeyClassification};
use sshd_support::{connect_scenario, keys_dir, scenario_port, step, Keys, USER};

const SCENARIO: &str = "proftpd-sftp";
const WITHIN: Duration = Duration::from_secs(5);

/// Serves one private key under the reference `key`.
struct KeyCreds(String);
impl CredentialStore for KeyCreds {
    fn get(&self, r: &CredentialRef) -> CredentialResult<SecretString> {
        if r.as_str() == "key" {
            Ok(SecretString::from(self.0.clone()))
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

struct NoFiles;
impl KeyFileReader for NoFiles {
    fn read(&self, path: &str, _e: bool) -> Result<KeyFileContent, KeyFileError> {
        panic!("unexpected key file read of {path}");
    }
    fn inspect(&self, path: &str) -> KeyFileFacts {
        panic!("unexpected key file inspection of {path}");
    }
}

async fn connect_with_key(key_file: &str) -> Box<dyn SshTransport> {
    let key = std::fs::read_to_string(keys_dir().join(key_file)).unwrap();
    assert!(matches!(
        classify_openssh_key(key.as_bytes()),
        KeyClassification::Valid { encrypted: false }
    ));
    let keys: Arc<dyn HostKeyStore> = Arc::new(Keys::default());
    let target = ConnectionTarget {
        hops: vec![Hop {
            host: "127.0.0.1".to_string(),
            port: scenario_port(SCENARIO),
            username: USER.to_string(),
            auth: AuthMethod::PrivateKey {
                credential_ref: CredentialRef::new("key"),
                passphrase_ref: None,
            },
        }],
    };
    for _ in 0..2 {
        match step(
            "connect()",
            ssh_transport::connect(
                &target,
                &KeyCreds(key.clone()),
                &NoFiles,
                keys.clone(),
                &NoPrompter,
            ),
        )
        .await
        .expect("public-key login should succeed")
        {
            ConnectOutcome::Connected(t) => return t,
            ConnectOutcome::PendingHostKeyConfirmation {
                host,
                port,
                raw_key,
                ..
            } => {
                keys.trust(&host, port, &raw_key).unwrap();
            }
        }
    }
    panic!("host key confirmation did not settle");
}

async fn sftp_round_trip(t: &mut Box<dyn SshTransport>, name: &str) {
    let mut sftp = step("open_sftp", t.open_sftp()).await.unwrap();
    let path = format!("/home/testuser/{name}");
    step("write_file", sftp.write_file(&path, b"via mod_sftp"))
        .await
        .unwrap();
    let entries = step("list_dir", sftp.list_dir("/home/testuser"))
        .await
        .unwrap();
    assert!(
        entries.iter().any(|e| e.name == name),
        "entries: {entries:?}"
    );
    assert_eq!(
        step("read_file", sftp.read_file(&path)).await.unwrap(),
        b"via mod_sftp"
    );
}

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn password_login_and_sftp_list_upload_download() {
    let mut t = connect_scenario(SCENARIO).await;
    sftp_round_trip(&mut t, "by-password.txt").await;
}

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn public_key_login_works_with_ed25519_and_rsa_keys() {
    for (file, name) in [
        ("user_ed25519", "by-ed25519.txt"),
        ("user_rsa", "by-rsa.txt"),
    ] {
        let mut t = connect_with_key(file).await;
        sftp_round_trip(&mut t, name).await;
    }
}

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn open_shell_is_refused_within_five_seconds() {
    let mut t = connect_scenario(SCENARIO).await;
    let started = Instant::now();
    let res = tokio::time::timeout(WITHIN, t.open_shell(PtySize { cols: 80, rows: 24 }))
        .await
        .unwrap_or_else(|_| panic!("open_shell hung for {:?}", started.elapsed()));
    // Either the shell request itself or the PTY request before it is refused.
    match res {
        Err(SshError::ShellUnavailable(_)) => {}
        // `ChannelError` is also the catch-all for failed channel opens and
        // send errors, so only the PTY refusal from `open_shell` counts.
        Err(SshError::ChannelError(msg)) if msg.contains("(PTY)") => {}
        Err(e) => panic!("unexpected error: {e:?}"),
        Ok(_) => panic!("open_shell unexpectedly succeeded"),
    }
}

#[ignore = "needs sshd containers, see tests/sshd/README.md"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn execute_is_refused_with_exec_unavailable_within_five_seconds() {
    let mut t = connect_scenario(SCENARIO).await;
    let started = Instant::now();
    let res = tokio::time::timeout(WITHIN, t.execute("uname -a"))
        .await
        .unwrap_or_else(|_| panic!("execute hung for {:?}", started.elapsed()));
    match res {
        Err(e) => assert_eq!(e.code(), "SSH_EXEC_UNAVAILABLE", "{e:?}"),
        Ok(out) => panic!("execute unexpectedly succeeded: {out:?}"),
    }
}
