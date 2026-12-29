//! Tests for the bounded SFTP re-open before the tools of a chat message are built (issue #1846).

use super::tests::dummy_session;
use super::*;
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, SshError};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Fails the first `fail_first` subsystem requests with `error`, then opens.
struct CountingSftp {
    calls: Arc<AtomicUsize>,
    fail_first: usize,
    error: SshError,
}
#[async_trait::async_trait]
impl SshTransport for CountingSftp {
    async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
        unreachable!("the retry never runs a command")
    }
    async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!("the retry never opens a shell")
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) < self.fail_first {
            return Err(self.error.clone());
        }
        Ok(Box::new(ssh_manager_core::ssh::mock::MockSftpSession::new()))
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

async fn session_with(fail_first: usize, error: SshError) -> (Session, Arc<AtomicUsize>) {
    let session = dummy_session(ServerId::new());
    session.set_capabilities_for_tests(SessionCapabilities {
        sftp: false,
        ..SessionCapabilities::ASSUMED
    });
    let calls = Arc::new(AtomicUsize::new(0));
    session
        .transport
        .replace(Box::new(CountingSftp {
            calls: calls.clone(),
            fail_first,
            error,
        }))
        .await;
    (session, calls)
}

#[tokio::test]
async fn test_transient_failure_is_retried_and_the_capability_returns() {
    let (session, calls) = session_with(0, SshError::Timeout).await;
    session.retry_sftp_open_for_tools().await;
    assert!(session.capabilities().sftp);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_transient_failure_is_tried_again_on_the_next_message() {
    let (session, calls) = session_with(1, SshError::Timeout).await;
    session.retry_sftp_open_for_tools().await;
    assert!(!session.capabilities().sftp);
    session.retry_sftp_open_for_tools().await;
    assert!(session.capabilities().sftp);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    // An open channel is not opened again.
    session.retry_sftp_open_for_tools().await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn test_refused_subsystem_is_not_retried_per_message() {
    // Refused request, or accepted and then ended before the version
    // reply: both are `SftpUnavailable`.
    let refused = SshError::SftpUnavailable("refused".to_string());
    let (session, calls) = session_with(usize::MAX, refused).await;
    for _ in 0..3 {
        session.retry_sftp_open_for_tools().await;
    }
    assert!(!session.capabilities().sftp);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_timeouts_and_other_channel_errors_are_not_remembered() {
    for error in [SshError::Timeout, SshError::ChannelError("x".to_string())] {
        let (session, calls) = session_with(usize::MAX, error).await;
        for _ in 0..3 {
            session.retry_sftp_open_for_tools().await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
}

#[tokio::test]
async fn test_refusal_seen_at_connect_is_not_retried() {
    let (session, calls) = session_with(0, SshError::Timeout).await;
    let session = session.with_sftp_subsystem_refused(true);
    session.retry_sftp_open_for_tools().await;
    assert!(!session.capabilities().sftp);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

/// The bound covers the wait for the SFTP lock too.
#[tokio::test(start_paused = true)]
async fn test_wait_for_a_busy_lock_is_bounded() {
    let (session, calls) = session_with(0, SshError::Timeout).await;
    let _busy = session.lock_sftp().await;
    let started = tokio::time::Instant::now();
    session.retry_sftp_open_for_tools().await;
    assert_eq!(started.elapsed(), crate::check_deadline::PROBE_TIMEOUT);
    assert!(!session.capabilities().sftp);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(start_paused = true)]
async fn test_hanging_open_is_bounded() {
    struct Hang;
    #[async_trait::async_trait]
    impl SshTransport for Hang {
        async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
            unreachable!()
        }
        async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
            unreachable!()
        }
        async fn open_sftp(
            &mut self,
        ) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
            std::future::pending().await
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }
    let session = dummy_session(ServerId::new());
    session.set_capabilities_for_tests(SessionCapabilities {
        sftp: false,
        ..SessionCapabilities::ASSUMED
    });
    session.transport.replace(Box::new(Hang)).await;
    session.retry_sftp_open_for_tools().await;
    assert!(!session.capabilities().sftp);
}
