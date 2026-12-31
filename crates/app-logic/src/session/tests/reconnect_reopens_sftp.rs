use super::*;

const SFTP_SERVER: &str = "/usr/lib/openssh/sftp-server";

struct ExecOnlySftp;
#[async_trait::async_trait]
impl SshTransport for ExecOnlySftp {
    async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
        Ok(CommandOutput {
            stdout: format!("{SFTP_SERVER}\n").into_bytes(),
            stderr: Vec::new(),
            exit_code: Some(0),
            truncated: false,
        })
    }
    async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        Err(SshError::ChannelError("subsystem refused".into()))
    }
    async fn open_sftp_via_exec(
        &mut self,
        command: &str,
    ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        assert_eq!(command, SFTP_SERVER);
        Ok(Box::new(ssh_manager_core::ssh::mock::MockSftpSession::new()))
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

/// Neither the subsystem nor the exec open works: the subsystem is
/// refused and the `sftp-server` start fails (or, with `hang`, the
/// subsystem request is never answered).
struct NoSftp {
    hang: bool,
}
#[async_trait::async_trait]
impl SshTransport for NoSftp {
    async fn execute(&mut self, c: &str) -> Result<CommandOutput, SshError> {
        ExecOnlySftp.execute(c).await
    }
    async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        if self.hang {
            std::future::pending().await
        }
        Err(SshError::ChannelError("subsystem refused".into()))
    }
    async fn open_sftp_via_exec(
        &mut self,
        _: &str,
    ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        Err(SshError::ChannelError("exec refused".into()))
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

async fn reconnect(session: &Session) {
    reconnect_with(session, Box::new(ExecOnlySftp)).await;
}

async fn reconnect_with(session: &Session, transport: Box<dyn SshTransport>) {
    *session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
    let claim = session.begin_reconnect().expect("claim");
    claim
        .succeed(
            transport,
            Box::new(DefaultOutputRedactor::new()),
            false,
            None,
            false,
        )
        .await;
}

#[tokio::test]
async fn test_reconnect_resets_a_shell_verdict_from_the_early_end() {
    let session = dummy_session(ServerId::new());
    session.record_shell_unavailable_from_early_end();
    assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);
    reconnect(&session).await;
    assert_eq!(session.capabilities().shell, ShellCapability::Unknown);
}

#[tokio::test]
async fn test_reconnect_keeps_a_shell_verdict_from_a_refused_request() {
    let session = dummy_session(ServerId::new());
    session.record_shell_verdict(ShellCapability::Unavailable);
    reconnect(&session).await;
    assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);
    // A later refusal replaces an earlier early-end verdict.
    session.record_shell_unavailable_from_early_end();
    session.record_shell_verdict(ShellCapability::Unavailable);
    reconnect(&session).await;
    assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);
}

#[tokio::test]
async fn test_reconnect_keeps_the_verdict_of_the_connect_check() {
    let session = dummy_session(ServerId::new()).with_capabilities(SessionCapabilities {
        shell: ShellCapability::Unavailable,
        ..SessionCapabilities::ASSUMED
    });
    reconnect(&session).await;
    assert_eq!(session.capabilities().shell, ShellCapability::Unavailable);
}

#[tokio::test]
async fn test_reset_of_the_early_end_verdict_is_announced() {
    let session = dummy_session(ServerId::new());
    let events = Arc::new(crate::events::TestEmitter::default());
    spawn_capabilities_watch(Uuid::new_v4(), &session, events.clone(), &test_scope());
    session.record_shell_unavailable_from_early_end();
    reconnect(&session).await;
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    let seen = events.events.lock().unwrap();
    let shells: Vec<_> = seen
        .iter()
        .filter(|(name, _)| name == "session-capabilities-changed")
        .map(|(_, p)| p["capabilities"]["shell"].clone())
        .collect();
    assert_eq!(shells.last().unwrap(), "unknown");
}

#[tokio::test]
async fn test_reconnect_opens_sftp_over_exec_and_records_it() {
    let session = dummy_session(ServerId::new());
    reconnect(&session).await;
    assert!(session.lock_sftp().await.is_open());
    let caps = session.capabilities();
    assert!(caps.sftp && caps.sftp_via_exec);
}

/// The lazy open (AI file actions) never starts a process: the subsystem
/// is refused here, so it fails and does not fall back to exec.
#[tokio::test]
async fn test_lazy_open_does_not_fall_back_to_exec() {
    let session = dummy_session(ServerId::new());
    session.transport.replace(Box::new(ExecOnlySftp)).await;
    assert!(crate::orchestration::ensure_sftp_open(&session)
        .await
        .is_err());
    assert!(!session.lock_sftp().await.is_open());
}

/// With exec off the reconnect does not try the fallback.
#[tokio::test]
async fn test_reconnect_without_exec_does_not_open_over_exec() {
    let session = dummy_session(ServerId::new());
    session.set_capabilities_for_tests(SessionCapabilities {
        exec: false,
        ..SessionCapabilities::ASSUMED
    });
    reconnect(&session).await;
    assert!(!session.lock_sftp().await.is_open());
    assert!(!session.capabilities().sftp);
}

/// The old channel was open over exec; on the new transport nothing opens,
/// so both flags drop and the channel stays closed.
async fn assert_reconnect_loses_sftp(hang: bool) {
    let session = dummy_session(ServerId::new());
    session.set_capabilities_for_tests(SessionCapabilities {
        exec: true,
        sftp: true,
        sftp_via_exec: true,
        ..SessionCapabilities::ASSUMED
    });
    reconnect_with(&session, Box::new(NoSftp { hang })).await;
    assert!(!session.lock_sftp().await.is_open());
    let caps = session.capabilities();
    assert!(!caps.sftp && !caps.sftp_via_exec);
}

#[tokio::test]
async fn test_reconnect_clears_sftp_flags_when_every_open_fails() {
    assert_reconnect_loses_sftp(false).await;
}

/// A subsystem request that is never answered is cut off by the probe
/// timeout instead of holding the reconnect.
#[tokio::test(start_paused = true)]
async fn test_reconnect_clears_sftp_flags_when_the_open_hangs() {
    assert_reconnect_loses_sftp(true).await;
}
