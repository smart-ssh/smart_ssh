//! Issue #1666: the probes of a connect that tell what the server offers
//! (command execution, SFTP, shell).
//!
//! Every command here is fixed text that never comes from the AI, a user or
//! the server (security invariant 14); the stderr of a probe is dropped
//! (invariant 13).

use ssh_manager_core::ssh::{PtySize, SshError, SshTransport};

use crate::sftp_open::{probe, Probe, PROBE_TIMEOUT};

/// What the exec probes found out.
pub(crate) struct ExecProbes {
    /// Command execution works (see [`run_exec_probes`]).
    pub exec: bool,
    pub sanitized_os: Option<String>,
    /// `id -u` said uid 0; `None` = unknown (also on the local pseudo-server).
    pub is_root: Option<bool>,
}

/// Runs `uname -a` and `id -u`. `exec` is `false` when the exec request is
/// refused, a probe times out, or `uname -a` ends with an empty stdout; a
/// probe that runs but exits non-zero (a restricted shell) keeps it `true`.
/// After a refusal or timeout the second probe is not tried.
pub(crate) async fn run_exec_probes(
    transport: &mut dyn SshTransport,
    is_local: bool,
) -> ExecProbes {
    let mut result = ExecProbes {
        exec: true,
        sanitized_os: None,
        is_root: None,
    };
    match probe(transport, "uname -a").await {
        Probe::Ran(output) if output.stdout.is_empty() => result.exec = false,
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
        match probe(transport, "id -u").await {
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
/// shell: opens one and drops it. `false` if the server refuses the shell
/// (`SSH_SHELL_UNAVAILABLE`); any other outcome counts as "possible".
pub(crate) async fn shell_possible(transport: &mut dyn SshTransport) -> bool {
    match tokio::time::timeout(
        PROBE_TIMEOUT,
        transport.open_shell(PtySize { cols: 80, rows: 24 }),
    )
    .await
    {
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
        let probes = run_exec_probes(&mut transport, false).await;
        assert!(!probes.exec);
        assert_eq!(transport.0, 1, "no second probe after a timeout");
        assert!(started.elapsed() <= Duration::from_secs(25));
    }

    /// A probe that exits non-zero but printed something keeps exec on
    /// (restricted shells); empty stdout turns it off.
    #[tokio::test]
    async fn test_nonzero_exit_keeps_exec_but_empty_stdout_does_not() {
        struct Answers(Vec<u8>);
        #[async_trait]
        impl SshTransport for Answers {
            async fn execute(&mut self, _: &str) -> Result<CommandOutput, SshError> {
                Ok(CommandOutput {
                    stdout: self.0.clone(),
                    stderr: Vec::new(),
                    exit_code: Some(1),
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
        assert!(
            run_exec_probes(&mut Answers(b"Linux x".to_vec()), false)
                .await
                .exec
        );
        assert!(!run_exec_probes(&mut Answers(Vec::new()), false).await.exec);
    }
}
