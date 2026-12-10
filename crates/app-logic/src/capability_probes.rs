//! Issue #1666: the probes that tell what the server offers (command
//! execution, the `sftp-server` path, shell). The connect and the reconnect
//! run them; nothing else executes commands here.
//!
//! Every command is fixed text that never comes from the AI, a user or the
//! server (security invariant 14); the stderr of a probe is dropped
//! (invariant 13). The general exec wrapper [`probe`] is private on purpose:
//! other modules get fixed-purpose probes only.

use std::time::Duration;

use tokio::time::Instant;

use ssh_manager_core::ssh::elevated::{parse_sftp_server_probe, sftp_server_probe_command};
use ssh_manager_core::ssh::{CommandOutput, PtySize, SshError, SshTransport};

/// Time limit of each probe; a server that never answers must not hang the
/// connect.
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

/// Time all capability checks of one connect (or the SFTP re-open of a
/// reconnect) may use together; a server that answers none of them ends the
/// connect within it.
pub(crate) const CHECKS_BUDGET: Duration = Duration::from_secs(25);

/// One deadline over the capability checks of a connect: each check gets the
/// time left, at most [`PROBE_TIMEOUT`]. A check that finds nothing left is
/// skipped and counts as not answered.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CheckDeadline(Instant);

impl CheckDeadline {
    pub(crate) fn start() -> Self {
        Self(Instant::now() + CHECKS_BUDGET)
    }

    /// The limit for the next check; `None` once the deadline is used up.
    pub(crate) fn limit(self) -> Option<Duration> {
        let left = self.0.saturating_duration_since(Instant::now());
        (!left.is_zero()).then(|| left.min(PROBE_TIMEOUT))
    }
}

enum Probe {
    Ran(CommandOutput),
    /// The server refused the exec request, or did not answer in time.
    NoExec,
    /// Another failure: says nothing about whether exec works.
    Failed(SshError),
}

async fn probe(transport: &mut dyn SshTransport, command: &str, deadline: CheckDeadline) -> Probe {
    let Some(limit) = deadline.limit() else {
        return Probe::NoExec;
    };
    match tokio::time::timeout(limit, transport.execute(command)).await {
        Ok(Ok(output)) => Probe::Ran(output),
        Ok(Err(SshError::ExecUnavailable(_))) | Err(_) => Probe::NoExec,
        Ok(Err(err)) => Probe::Failed(err),
    }
}

/// The path of the server's `sftp-server` binary (`sshd_config`, then the
/// usual places), validated before it becomes part of a command line.
/// `None` if the probe finds none or does not run.
pub(crate) async fn sftp_server_path(
    transport: &mut dyn SshTransport,
    deadline: CheckDeadline,
) -> Option<String> {
    match probe(transport, &sftp_server_probe_command(), deadline).await {
        Probe::Ran(output) => parse_sftp_server_probe(&output),
        Probe::NoExec | Probe::Failed(_) => None,
    }
}

/// What the exec probes found out.
pub(crate) struct ExecProbes {
    /// Command execution works (see [`run_exec_probes`]).
    pub exec: bool,
    pub sanitized_os: Option<String>,
    /// `id -u` said uid 0; `None` = unknown (also on the local pseudo-server).
    pub is_root: Option<bool>,
}

impl ExecProbes {
    /// Nothing was asked of the server (profile "file transfer only",
    /// issue #1669): no command execution, nothing known about it.
    pub(crate) fn none() -> Self {
        Self {
            exec: false,
            sanitized_os: None,
            is_root: None,
        }
    }
}

/// Runs `uname -a` and `id -u`. `exec` is `false` when the exec request is
/// refused, a probe times out, or `uname -a` exits 0 with an empty stdout (a
/// `ForceCommand` that swallows the command); a probe that exits non-zero
/// keeps it `true`, whatever it printed (a restricted shell, or a server
/// without `uname` such as the Windows local terminal). After a refusal or
/// timeout the second probe is not tried; a probe the `deadline` leaves no
/// time for counts as a timeout.
pub(crate) async fn run_exec_probes(
    transport: &mut dyn SshTransport,
    is_local: bool,
    deadline: CheckDeadline,
) -> ExecProbes {
    let mut result = ExecProbes {
        exec: true,
        sanitized_os: None,
        is_root: None,
    };
    match probe(transport, "uname -a", deadline).await {
        Probe::Ran(output) if output.stdout.is_empty() && output.exit_code == Some(0) => {
            result.exec = false;
        }
        Probe::Ran(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            result.sanitized_os = crate::orchestration::sanitize_uname_output(&text);
        }
        Probe::NoExec => result.exec = false,
        Probe::Failed(err) => tracing::debug!(error = %err, "uname probe failed"),
    }
    // Issue #544: root probe for the file browser's elevation controls. Real
    // SSH sessions only; any failure means "unknown" (never fails connect).
    if result.exec && !is_local {
        match probe(transport, "id -u", deadline).await {
            Probe::Ran(out) => {
                result.is_root =
                    crate::orchestration::parse_id_u_output(&String::from_utf8_lossy(&out.stdout));
            }
            Probe::NoExec => result.exec = false,
            Probe::Failed(err) => tracing::debug!(error = %err, "id -u probe failed"),
        }
    }
    result
}

/// With neither exec nor SFTP the connect only makes sense if there is a
/// shell: opens one and drops it. `false` if the server refuses the shell or
/// its terminal (`SSH_SHELL_UNAVAILABLE`, which the transport also answers to
/// a refused PTY); any other outcome counts as "possible", also a check the
/// `deadline` leaves no time for (it did not run, so it proves nothing).
pub(crate) async fn shell_possible(
    transport: &mut dyn SshTransport,
    deadline: CheckDeadline,
) -> bool {
    let Some(limit) = deadline.limit() else {
        return true;
    };
    match tokio::time::timeout(limit, transport.open_shell(PtySize { cols: 80, rows: 24 })).await {
        Ok(Err(SshError::ShellUnavailable(_))) => false,
        Ok(_) | Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ssh_manager_core::ssh::CommandOutput;
    use ssh_manager_core::ssh::InteractiveShell;
    use std::time::Duration;

    /// Every command hangs; counts how many were started.
    struct Hanging(usize);

    #[async_trait]
    impl SshTransport for Hanging {
        async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
            self.0 += 1;
            std::future::pending().await
        }
        async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
            unreachable!()
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }

    /// Issue #1666: a server that never answers costs one time limit, not
    /// one per probe, and the connect stays well within 25 s.
    #[tokio::test(start_paused = true)]
    async fn test_hanging_exec_ends_within_one_probe_timeout() {
        let started = tokio::time::Instant::now();
        let mut transport = Hanging(0);
        let probes = run_exec_probes(&mut transport, false, CheckDeadline::start()).await;
        assert!(!probes.exec);
        assert_eq!(transport.0, 1, "no second probe after a timeout");
        assert!(started.elapsed() <= Duration::from_secs(25));
    }

    /// Issue #1833: every request hangs; all checks together stay within the
    /// deadline, and the shell check that was cut short does not say the
    /// shell is unavailable.
    #[tokio::test(start_paused = true)]
    async fn test_nothing_answered_all_checks_end_within_one_deadline() {
        struct Silent;
        #[async_trait]
        impl SshTransport for Silent {
            async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
                std::future::pending().await
            }
            async fn open_shell(
                &mut self,
                _: PtySize,
            ) -> Result<Box<dyn InteractiveShell>, SshError> {
                std::future::pending().await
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
        let started = tokio::time::Instant::now();
        let deadline = CheckDeadline::start();
        let mut transport = Silent;
        // Another 10 s of time is spent before the checks: they get the rest.
        tokio::time::sleep(Duration::from_secs(8)).await;
        assert!(!run_exec_probes(&mut transport, false, deadline).await.exec);
        let sftp = crate::sftp_open::open_sftp(
            &mut transport,
            crate::sftp_open::Fallback::OverExec,
            deadline,
        )
        .await;
        assert!(matches!(sftp, Err(SshError::Timeout)));
        assert!(shell_possible(&mut transport, deadline).await);
        assert_eq!(started.elapsed(), CHECKS_BUDGET);
        // Used up: nothing is started any more.
        assert!(deadline.limit().is_none());
        let again = crate::sftp_open::open_sftp(
            &mut transport,
            crate::sftp_open::Fallback::SubsystemOnly,
            deadline,
        )
        .await;
        assert!(matches!(again, Err(SshError::Timeout)));
        assert_eq!(started.elapsed(), CHECKS_BUDGET);
    }

    /// `uname -a` with empty stdout turns exec off only on exit 0; a probe
    /// that exits non-zero keeps it on, printed or not (restricted shells,
    /// the Windows local terminal).
    #[tokio::test]
    async fn test_empty_stdout_turns_exec_off_only_on_exit_zero() {
        struct Answers(Vec<u8>, Option<i32>);
        #[async_trait]
        impl SshTransport for Answers {
            async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
                Ok(CommandOutput {
                    stdout: self.0.clone(),
                    stderr: Vec::new(),
                    exit_code: self.1,
                    truncated: false,
                })
            }
            async fn open_shell(
                &mut self,
                _: PtySize,
            ) -> Result<Box<dyn InteractiveShell>, SshError> {
                unreachable!()
            }
            async fn disconnect(&mut self) -> Result<(), SshError> {
                Ok(())
            }
        }
        let exec = |out: &'static [u8], code| async move {
            run_exec_probes(
                &mut Answers(out.to_vec(), code),
                false,
                CheckDeadline::start(),
            )
            .await
            .exec
        };
        assert!(exec(b"Linux x", Some(1)).await);
        assert!(exec(b"", Some(1)).await, "non-zero exit, empty stdout");
        assert!(exec(b"", None).await, "no exit code (signal)");
        assert!(!exec(b"", Some(0)).await, "swallowed command");
    }
}

/// A shell that refuses its PTY reports the same error as a refused shell
/// request; the connect must not count it as "a shell is possible".
#[cfg(test)]
mod shell_tests {
    use super::*;
    use async_trait::async_trait;
    use ssh_manager_core::ssh::InteractiveShell;

    /// `true`: the server refuses the shell or its PTY.
    struct OpenShell(bool);

    #[async_trait]
    impl SshTransport for OpenShell {
        async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
            unreachable!()
        }
        async fn open_shell(&mut self, _: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
            Err(if self.0 {
                SshError::ShellUnavailable("PTY refused".into())
            } else {
                SshError::SessionClosed("x".into())
            })
        }
        async fn disconnect(&mut self) -> Result<(), SshError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_refused_shell_or_pty_is_not_possible_other_errors_are() {
        assert!(!shell_possible(&mut OpenShell(true), CheckDeadline::start()).await);
        assert!(shell_possible(&mut OpenShell(false), CheckDeadline::start()).await);
    }
}
