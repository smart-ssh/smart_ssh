//! Tests for the command-shell probe of a reconnect (issue #2088): only with
//! exec, bounded by `PROBE_TIMEOUT`, `Other` on every error path.

use super::tests::dummy_session;
use super::*;
use ssh_manager_core::ssh::{CommandOutput, CommandShell, InteractiveShell, SshError};
use std::sync::atomic::{AtomicUsize, Ordering};

enum Answer {
    Posix,
    Never,
}

/// Counts shell probes; opens SFTP normally.
struct ProbeTransport {
    probes: Arc<AtomicUsize>,
    answer: Answer,
}
#[async_trait::async_trait]
impl SshTransport for ProbeTransport {
    async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
        unreachable!("the probe is overridden")
    }
    async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!("a reconnect opens no shell")
    }
    async fn open_sftp(&mut self) -> Result<Box<dyn ssh_manager_core::ssh::SftpSession>, SshError> {
        Ok(Box::new(ssh_manager_core::ssh::mock::MockSftpSession::new()))
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
    async fn probe_command_shell(&mut self) -> CommandShell {
        self.probes.fetch_add(1, Ordering::SeqCst);
        match self.answer {
            Answer::Posix => CommandShell::Posix,
            Answer::Never => std::future::pending().await,
        }
    }
}

async fn reconnect(exec: bool, answer: Answer) -> (Session, usize) {
    let session = dummy_session(ServerId::new());
    session.set_capabilities_for_tests(SessionCapabilities {
        exec,
        ..SessionCapabilities::ASSUMED
    });
    // A previous connection with a POSIX shell must not leak through.
    session.safety.store_command_shell(CommandShell::Posix);
    *session.conn.status.lock().unwrap() = ConnectionStatus::Disconnected;
    let probes = Arc::new(AtomicUsize::new(0));
    let claim = session.begin_reconnect().expect("claim");
    claim
        .succeed(
            Box::new(ProbeTransport {
                probes: probes.clone(),
                answer,
            }),
            Box::new(ssh_manager_core::ai::DefaultOutputRedactor::new()),
            false,
            None,
            false,
        )
        .await;
    let count = probes.load(Ordering::SeqCst);
    (session, count)
}

#[tokio::test]
async fn test_without_exec_no_probe_is_sent_and_shell_is_not_posix() {
    let (session, probes) = reconnect(false, Answer::Posix).await;
    assert_eq!(probes, 0);
    assert_eq!(session.safety.command_shell(), CommandShell::Other);
}

#[tokio::test]
async fn test_with_exec_the_answer_is_stored() {
    let (session, probes) = reconnect(true, Answer::Posix).await;
    assert_eq!(probes, 1);
    assert_eq!(session.safety.command_shell(), CommandShell::Posix);
}

#[tokio::test(start_paused = true)]
async fn test_unanswered_probe_is_bounded_and_reconnect_completes() {
    let started = tokio::time::Instant::now();
    let (session, probes) = reconnect(true, Answer::Never).await;
    assert_eq!(probes, 1);
    assert_eq!(started.elapsed(), crate::check_deadline::PROBE_TIMEOUT);
    assert_eq!(session.safety.command_shell(), CommandShell::Other);
    assert_eq!(
        *session.conn.status.lock().unwrap(),
        ConnectionStatus::Connected
    );
    // The new transport is installed and SFTP was re-opened from it.
    assert!(session.capabilities().sftp);
    assert!(session.lock_sftp().await.is_open());
}
