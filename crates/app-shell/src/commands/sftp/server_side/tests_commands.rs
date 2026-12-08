//! Spec 0054, part 3: recursive delete/chown on the elevated channel run on
//! the server; when that fails, the checked SFTP steps take over.
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use ssh_manager_core::ssh::mock::MockSftpSession;
use ssh_manager_core::ssh::{CommandOutput, InteractiveShell, PtySize, SshTransport};

use super::*;
use crate::elevated_sftp::ElevatedSftp;

/// Exec command and its stdin.
type Seen = Vec<(String, Vec<u8>)>;

/// Records each exec command and its stdin; answers with `exit_code`.
#[derive(Clone)]
struct Exec {
    seen: Arc<Mutex<Seen>>,
    exit_code: i32,
    /// How long the command runs.
    takes: std::time::Duration,
}

#[async_trait]
impl SshTransport for Exec {
    async fn execute(&mut self, command: &str) -> Result<CommandOutput, SshError> {
        self.execute_with_stdin(command, b"").await
    }
    async fn execute_with_stdin(
        &mut self,
        command: &str,
        stdin: &[u8],
    ) -> Result<CommandOutput, SshError> {
        self.seen
            .lock()
            .unwrap()
            .push((command.to_string(), stdin.to_vec()));
        tokio::time::sleep(self.takes).await;
        Ok(CommandOutput {
            stdout: Vec::new(),
            stderr: b"sudo: a password is required".to_vec(),
            exit_code: Some(self.exit_code),
            truncated: false,
        })
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

struct Fixture {
    session: Session,
    registry: ElevatedSftpRegistry,
    session_id: SessionId,
    exec: Exec,
    elevated: MockSftpSession,
}

fn fixture(exit_code: i32, sudo_auth: SudoAuth) -> Fixture {
    let exec = Exec {
        seen: Arc::default(),
        exit_code,
        takes: std::time::Duration::ZERO,
    };
    let mut session = app_logic::test_support::session_with_transport(Box::new(exec.clone()));
    session.set_sudo_password_for_tests(Some(secrecy::SecretString::from("pw".to_string())));
    let elevated = MockSftpSession::new().with_file("/t", "x");
    let registry = ElevatedSftpRegistry::default();
    let session_id = SessionId::new_v4();
    registry.insert_for_tests(
        session_id,
        ElevatedSftp {
            target_user: "root".to_string(),
            sudo_auth,
            server_logging: false,
            sftp: Box::new(elevated.clone()),
        },
    );
    Fixture {
        session,
        registry,
        session_id,
        exec,
        elevated,
    }
}

impl Fixture {
    fn channel(&self) -> BrowserChannel {
        BrowserChannel::for_tests(&self.registry, self.session_id, Some("root".to_string()))
    }
    fn commands(&self) -> Seen {
        self.exec.seen.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn test_elevated_delete_and_chown_run_as_one_command_on_the_server() {
    let f = fixture(0, SudoAuth::Nopasswd);
    delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
    let count = chown_impl(&f.session, &f.channel(), "/t", Some("0"), Some("5"), true)
        .await
        .unwrap();
    assert_eq!(count, 0, "no count from the server");
    let commands: Vec<String> = f.commands().into_iter().map(|(c, _)| c).collect();
    assert_eq!(commands.len(), 2, "{commands:?}");
    assert!(
        commands[0].contains("sudo -n -u root -- /bin/sh -c") && commands[0].contains("rm -rf --"),
        "{}",
        commands[0]
    );
    assert!(
        commands[1].contains("chown -R -P -h -- 0:5"),
        "{}",
        commands[1]
    );
    assert!(f.elevated.file_content("/t").is_some(), "SFTP untouched");
    assert!(
        !f.elevated
            .calls()
            .iter()
            .any(|c| c.starts_with("remove") || c.starts_with("set_")),
        "{:?}",
        f.elevated.calls()
    );
}

#[tokio::test]
async fn test_password_channel_passes_the_stored_password_on_stdin() {
    let f = fixture(0, SudoAuth::Password);
    delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
    let (command, stdin) = f.commands().remove(0);
    assert!(command.contains("sudo -S -k -p"), "{command}");
    assert_eq!(stdin, b"pw\n");
}

#[tokio::test]
async fn test_a_failing_server_command_falls_back_to_the_checked_steps() {
    let f = fixture(1, SudoAuth::Nopasswd);
    delete_impl(&f.session, &f.channel(), "/t").await.unwrap();
    assert_eq!(f.commands().len(), 1);
    assert!(f.elevated.file_content("/t").is_none(), "deleted over SFTP");
}

#[tokio::test]
async fn test_normal_channel_never_runs_a_server_command() {
    let f = fixture(0, SudoAuth::Nopasswd);
    f.session
        .set_sftp_for_tests(Box::new(MockSftpSession::new().with_file("/t", "x")))
        .await;
    let normal = BrowserChannel::for_tests(&f.registry, f.session_id, None);
    delete_impl(&f.session, &normal, "/t").await.unwrap();
    assert!(f.commands().is_empty());
}

fn entries_events(emitter: &app_logic::events::TestEmitter) -> Vec<serde_json::Value> {
    emitter
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|(_, p)| p.get("entries").filter(|e| !e.is_null()).cloned())
        .collect()
}

/// A command that takes a while gets a row that says it runs on the server
/// (no counts); a quick one gets no row at all.
#[tokio::test(start_paused = true)]
async fn test_a_long_server_command_shows_a_running_row_a_quick_one_none() {
    for (secs, row) in [(0, false), (5, true)] {
        let mut f = fixture(0, SudoAuth::Nopasswd);
        f.exec.takes = std::time::Duration::from_secs(secs);
        f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
        let emitter = app_logic::events::TestEmitter::default();
        delete_impl_reporting(
            Some((&emitter, f.session_id)),
            &f.session,
            &f.channel(),
            "/t",
        )
        .await
        .unwrap();
        let entries = entries_events(&emitter);
        if row {
            assert_eq!(
                entries,
                vec![serde_json::json!({"done": 0, "total": null, "onServer": true})]
            );
            assert!(
                emitter.events.lock().unwrap().len() >= 3,
                "started, running, finished"
            );
        } else {
            assert!(emitter.events.lock().unwrap().is_empty(), "no row");
        }
    }
}

/// A recursive chmod runs on the server with the symbolic mode; with
/// special bits (or when they are to be applied) the checked steps run.
#[tokio::test]
async fn test_elevated_chmod_runs_on_the_server_unless_special_bits_are_involved() {
    let f = fixture(0, SudoAuth::Nopasswd);
    let count = chmod_impl(&f.session, &f.channel(), "/t", 0o640, true, false)
        .await
        .unwrap();
    assert_eq!(count, 0, "no count from the server");
    let commands: Vec<String> = f.commands().into_iter().map(|(c, _)| c).collect();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(
        commands[0].contains("chmod -R -- a-x,u=rwX,g=rX,o-rwx"),
        "{}",
        commands[0]
    );

    for (mode, apply_special_bits) in [(0o2750, true), (0o750, true), (0o4755, false)] {
        let f = fixture(0, SudoAuth::Nopasswd);
        chmod_impl(
            &f.session,
            &f.channel(),
            "/t",
            mode,
            true,
            apply_special_bits,
        )
        .await
        .unwrap();
        assert!(f.commands().is_empty(), "{mode:o} {apply_special_bits}");
        assert!(
            f.elevated
                .calls()
                .iter()
                .any(|c| c.starts_with("set_permissions")),
            "{mode:o}: {:?}",
            f.elevated.calls()
        );
    }
}

/// A fallback after a long server command switches the row back to counts
/// at once, before the checked steps found a folder.
#[tokio::test(start_paused = true)]
async fn test_a_fallback_ends_the_running_indicator_at_once() {
    let mut f = fixture(1, SudoAuth::Nopasswd);
    f.exec.takes = std::time::Duration::from_secs(5);
    f.session = app_logic::test_support::session_with_transport(Box::new(f.exec.clone()));
    let emitter = app_logic::events::TestEmitter::default();
    delete_impl_reporting(
        Some((&emitter, f.session_id)),
        &f.session,
        &f.channel(),
        "/t",
    )
    .await
    .unwrap();
    assert_eq!(
        entries_events(&emitter)[..2],
        [
            serde_json::json!({"done": 0, "total": null, "onServer": true}),
            serde_json::json!({"done": 0, "total": null, "onServer": false}),
        ]
    );
}

/// A transport that can split the start: the command ends when `release`
/// is notified or when it is cancelled.
struct Split {
    release: Arc<tokio::sync::Notify>,
}

struct SplitRun {
    release: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl ssh_manager_core::ssh::RunningExec for SplitRun {
    async fn run(
        self: Box<Self>,
        cancel: tokio::sync::oneshot::Receiver<()>,
        _sink: ssh_manager_core::ssh::ExecOutputSink,
    ) -> Result<ssh_manager_core::ssh::ExecOutcome, SshError> {
        let cancelled = tokio::select! {
            () = self.release.notified() => false,
            _ = cancel => true,
        };
        Ok(ssh_manager_core::ssh::ExecOutcome {
            output: CommandOutput {
                stdout: Vec::new(),
                stderr: Vec::new(),
                exit_code: (!cancelled).then_some(0),
                truncated: false,
            },
            cancelled,
        })
    }
}

#[async_trait]
impl SshTransport for Split {
    async fn execute(&mut self, _command: &str) -> Result<CommandOutput, SshError> {
        unreachable!("the split start is used")
    }
    async fn start_exec(
        &mut self,
        _command: &str,
        _stdin: Option<&[u8]>,
    ) -> Result<Option<Box<dyn ssh_manager_core::ssh::RunningExec>>, SshError> {
        Ok(Some(Box::new(SplitRun {
            release: self.release.clone(),
        })))
    }
    async fn open_shell(&mut self, _size: PtySize) -> Result<Box<dyn InteractiveShell>, SshError> {
        unreachable!()
    }
    async fn disconnect(&mut self) -> Result<(), SshError> {
        Ok(())
    }
}

/// The transport is free while the command runs; stopping the operation
/// closes the channel and the checked steps do not run.
#[tokio::test(start_paused = true)]
async fn test_the_server_command_runs_without_the_transport_lock_and_stops() {
    let mut f = fixture(0, SudoAuth::Nopasswd);
    let release = Arc::new(tokio::sync::Notify::new());
    f.session = app_logic::test_support::session_with_transport(Box::new(Split {
        release: release.clone(),
    }));
    let channel = f.channel();
    let delete = delete_impl(&f.session, &channel, "/t");
    let check = async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let free = tokio::time::timeout(
            std::time::Duration::from_millis(10),
            f.session.transport.lock(),
        )
        .await
        .is_ok();
        assert!(free, "transport free");
        release.notify_one();
    };
    let (result, ()) = tokio::join!(delete, check);
    result.unwrap();
    assert!(
        f.elevated.file_content("/t").is_some(),
        "done on the server"
    );

    let delete = delete_impl(&f.session, &channel, "/t");
    let stop = async {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        f.registry
            .ops()
            .stop_elevated(f.session_id, crate::file_ops::StopReason::Stopped);
    };
    let (result, ()) = tokio::join!(delete, stop);
    assert_eq!(
        result.unwrap_err().code,
        Some(super::super::transfer::FILE_OPERATION_STOPPED)
    );
    assert!(
        f.elevated.file_content("/t").is_some(),
        "checked steps stopped"
    );
}
